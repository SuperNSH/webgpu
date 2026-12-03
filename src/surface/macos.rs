use std::{cell::Cell, rc::Rc};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_macos::{ComponentContext, Components, NativeComponent};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
};
use objc2_app_kit::{NSResponder, NSScreen, NSView};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CAMetalLayer;

use super::apple::{self, COMPONENT, CanvasProps};

#[derive(Default)]
pub(crate) struct CanvasViewIvars {
    context_id: Cell<u32>,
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
            self.changed();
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
        view
    }

    fn metal_layer(&self) -> Option<Retained<CAMetalLayer>> {
        self.layer()?.downcast::<CAMetalLayer>().ok()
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
        if let Some(layer) = self.metal_layer() {
            let size = self.frame().size;
            apple::resize(id, &layer, size.width, size.height, self.scale());
        }
    }

    fn retag(&self, display_p3: bool, extended: bool) {
        if let Some(layer) = self.metal_layer() {
            apple::tag_colorspace(&layer, display_p3, extended);
        }
    }

    fn attach(&self, id: u32, display_p3: bool, extended: bool) {
        let Some(layer) = self.metal_layer() else {
            return;
        };
        apple::tag_colorspace(&layer, display_p3, extended);
        self.ivars().context_id.set(id);
        let size = self.frame().size;
        apple::attach(id, &layer, size.width, size.height, self.scale());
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
        let first = self.props.set(name, value);
        match self.props.context_id {
            Some(id) if first => self
                .view
                .attach(id, self.props.display_p3, self.props.extended),
            Some(_) if name != "contextId" => {
                self.view.retag(self.props.display_p3, self.props.extended)
            }
            _ => {}
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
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
