use std::{cell::Cell, rc::Rc};

use nsh_core::{JsonValue, prelude::*};
use nsh_platform_ios::{ComponentContext, Components, NativeComponent};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Allocated, Retained},
    runtime::AnyClass,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_quartz_core::CAMetalLayer;
use objc2_ui_kit::{UIResponder, UITraitEnvironment, UIView};

use super::apple::{self, COMPONENT, CanvasProps, PropChange};

const UNSET: (f64, f64, f64) = (-1.0, -1.0, -1.0);

pub(crate) struct CanvasViewIvars {
    context_id: Cell<u32>,
    last: Cell<(f64, f64, f64)>,
}

impl Default for CanvasViewIvars {
    fn default() -> Self {
        Self {
            context_id: Cell::new(0),
            last: Cell::new(UNSET),
        }
    }
}

define_class!(
    #[unsafe(super(UIView, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "NshWebGPUCanvasView"]
    #[ivars = CanvasViewIvars]
    pub(crate) struct CanvasView;

    unsafe impl NSObjectProtocol for CanvasView {}

    impl CanvasView {
        #[unsafe(method(layerClass))]
        fn layer_class() -> &'static AnyClass {
            CAMetalLayer::class()
        }

        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            // SAFETY: UIView's own.
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.changed();
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            // SAFETY: UIView's own.
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            self.changed();
        }
    }
);

impl CanvasView {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc(mtm);
        let this = this.set_ivars(CanvasViewIvars::default());
        // SAFETY: UIView's designated initializer.
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: CGRect::ZERO] };
        view.setUserInteractionEnabled(false);
        view
    }

    fn metal_layer(&self) -> Option<Retained<CAMetalLayer>> {
        self.layer().downcast::<CAMetalLayer>().ok()
    }

    fn scale(&self) -> f64 {
        // SAFETY: a plain getter of the view's trait collection.
        let scale = unsafe { self.traitCollection().displayScale() };
        if scale > 0.0 { scale } else { 1.0 }
    }

    fn changed(&self) {
        let id = self.ivars().context_id.get();
        if id == 0 {
            return;
        }
        let scale = self.scale();
        let size = self.bounds().size;
        let next = (size.width, size.height, scale);
        if self.ivars().last.get() == next {
            return;
        }
        if let Some(layer) = self.metal_layer() {
            self.setContentScaleFactor(scale);
            self.ivars().last.set(next);
            apple::resize(id, &layer, size.width, size.height, scale);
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
        let scale = self.scale();
        self.setContentScaleFactor(scale);
        let size = self.bounds().size;
        self.ivars().last.set((size.width, size.height, scale));
        apple::attach(id, &layer, size.width, size.height, scale);
    }
}

struct Canvas {
    view: Retained<CanvasView>,
    props: CanvasProps,
}

impl NativeComponent for Canvas {
    fn view(&self) -> &UIView {
        &self.view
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
        if let Some(id) = self.props.context_id {
            self.view.ivars().context_id.set(0);
            apple::detach(id);
        }
    }
}

#[native_components(ios)]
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
