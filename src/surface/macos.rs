use std::{
    cell::{Cell, OnceCell},
    rc::Rc,
};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_macos::{ComponentContext, Components, NativeComponent};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    sel,
};
use objc2_app_kit::{
    NSResponder, NSScreen, NSView, NSWindowDidChangeOcclusionStateNotification,
    NSWindowOcclusionState,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
};
use objc2_quartz_core::CAMetalLayer;

use super::apple::{self, COMPONENT, CanvasProps, PropChange};
use crate::api::canvas_context;

const UNSET: (f64, f64, f64) = (-1.0, -1.0, -1.0);

pub(crate) struct CanvasViewIvars {
    context_id: Cell<u32>,
    layer: OnceCell<Retained<CAMetalLayer>>,
    last: Cell<(f64, f64, f64)>,
}

impl Default for CanvasViewIvars {
    fn default() -> Self {
        Self {
            context_id: Cell::new(0),
            layer: OnceCell::new(),
            last: Cell::new(UNSET),
        }
    }
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshWebGPUCanvasView"]
    #[ivars = CanvasViewIvars]
    pub(crate) struct CanvasView;

    unsafe impl NSObjectProtocol for CanvasView {}

    impl CanvasView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method_id(hitTest:))]
        fn hit_test(&self, _point: NSPoint) -> Option<Retained<NSView>> {
            None
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            // SAFETY: NSView's own setFrameSize:.
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            self.changed();
        }

        #[unsafe(method(viewDidChangeBackingProperties))]
        fn did_change_backing_properties(&self) {
            // SAFETY: NSView's own.
            let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
            self.changed();
        }

        #[unsafe(method(viewDidMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: NSView's own.
            let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
            self.remove_occlusion_observer();
            if let Some(window) = self.window() {
                let center = NSNotificationCenter::defaultCenter();
                // SAFETY: occlusionChanged: takes &NSNotification; observers are removed on window change and Drop.
                unsafe {
                    center.addObserver_selector_name_object(
                        self,
                        sel!(occlusionChanged:),
                        Some(NSWindowDidChangeOcclusionStateNotification),
                        Some(&window),
                    );
                }
                self.set_occluded(!window.occlusionState().contains(NSWindowOcclusionState::Visible));
                self.changed();
            } else {
                self.set_occluded(true);
            }
        }

        #[unsafe(method(occlusionChanged:))]
        fn occlusion_changed(&self, _: &NSNotification) {
            let visible = self
                .window()
                .is_some_and(|w| w.occlusionState().contains(NSWindowOcclusionState::Visible));
            self.set_occluded(!visible);
        }
    }
);

impl CanvasView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc(mtm);
        let this = this.set_ivars(CanvasViewIvars::default());
        // SAFETY: NSView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
        let layer = CAMetalLayer::new();
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        let _ = view.ivars().layer.set(layer);
        view
    }

    fn metal_layer(&self) -> Option<&CAMetalLayer> {
        self.ivars().layer.get().map(std::ops::Deref::deref)
    }

    fn remove_occlusion_observer(&self) {
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: removes only this view's registration for the occlusion notification name.
        unsafe {
            center.removeObserver_name_object(
                self,
                Some(NSWindowDidChangeOcclusionStateNotification),
                None,
            );
        }
    }

    fn set_occluded(&self, occluded: bool) {
        let id = self.ivars().context_id.get();
        if id != 0 {
            canvas_context::set_occluded(id, occluded);
        }
    }

    fn scale(&self) -> f64 {
        if let Some(window) = self.window() {
            return window.backingScaleFactor();
        }
        NSScreen::mainScreen(self.mtm()).map_or(1.0, |s| s.backingScaleFactor())
    }

    fn changed(&self) {
        let id = self.ivars().context_id.get();
        if id == 0 {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let scale = window.backingScaleFactor();
        let size = self.frame().size;
        let next = (size.width, size.height, scale);
        if self.ivars().last.get() == next {
            return;
        }
        if let Some(layer) = self.metal_layer() {
            self.ivars().last.set(next);
            apple::resize(id, layer, size.width, size.height, scale);
        }
    }

    fn retag(&self, display_p3: bool, extended: bool) {
        if let Some(layer) = self.metal_layer() {
            apple::tag_colorspace(layer, display_p3, extended);
        }
    }

    fn attach(&self, id: u32, display_p3: bool, extended: bool) {
        let Some(layer) = self.metal_layer() else {
            return;
        };
        apple::tag_colorspace(layer, display_p3, extended);
        self.ivars().context_id.set(id);
        let size = self.frame().size;
        let scale = self.scale();
        self.ivars().last.set((size.width, size.height, scale));
        apple::attach(id, layer, size.width, size.height, scale);
        if let Some(window) = self.window() {
            self.set_occluded(
                !window
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible),
            );
        }
    }
}

struct Canvas {
    view: Retained<CanvasView>,
    props: CanvasProps,
}

impl NativeComponent for Canvas {
    fn view(&self) -> Retained<NSView> {
        Retained::into_super(self.view.clone())
    }

    fn set_prop(&mut self, name: &str, value: Option<&JsonValue>) {
        match self.props.set(name, value) {
            PropChange::Attach(id) => {
                self.view
                    .attach(id, self.props.display_p3, self.props.extended)
            }
            PropChange::Retag if self.props.context_id.is_some() => {
                self.view.retag(self.props.display_p3, self.props.extended)
            }
            _ => {}
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        self.view.remove_occlusion_observer();
        if let Some(id) = self.props.context_id {
            self.view.ivars().context_id.set(0);
            apple::detach(id);
        }
    }
}

#[native_components(macos)]
fn components(components: &Components) {
    components.register(
        COMPONENT,
        Rc::new(|_context: ComponentContext| -> Box<dyn NativeComponent> {
            let mtm = MainThreadMarker::new().expect("components are made on the main thread");
            Box::new(Canvas {
                view: CanvasView::new(mtm),
                props: CanvasProps::default(),
            })
        }),
    );
}
