use std::sync::Arc;

use parking_lot::{Mutex, MutexGuard};
use rustc_hash::{FxBuildHasher, FxHashMap};

#[derive(Clone)]
pub struct View {
    pub surface: Arc<wgpu::Surface<'static>>,
    pub width: u32,
    pub height: u32,
    device: Option<wgpu::Device>,
    on_presented: Option<Arc<dyn Fn() + Send + Sync>>,
}

static VIEWS: Mutex<FxHashMap<u32, View>> = Mutex::new(FxHashMap::with_hasher(FxBuildHasher));

fn views() -> MutexGuard<'static, FxHashMap<u32, View>> {
    VIEWS.lock()
}

pub fn attach(context_id: u32, surface: wgpu::Surface<'static>, width: u32, height: u32) {
    let replaced = views().insert(
        context_id,
        View {
            surface: Arc::new(surface),
            width,
            height,
            device: None,
            on_presented: None,
        },
    );
    drop(replaced);
}

pub fn resize(context_id: u32, width: u32, height: u32) {
    if let Some(view) = views().get_mut(&context_id) {
        view.width = width;
        view.height = height;
    }
}

pub fn detach(context_id: u32) {
    let view = take(context_id);
    drop(view);
}

pub(crate) fn take(context_id: u32) -> Option<View> {
    views().remove(&context_id)
}

pub fn get(context_id: u32) -> Option<View> {
    views().get(&context_id).cloned()
}

pub fn weak_surface(context_id: u32) -> Option<std::sync::Weak<wgpu::Surface<'static>>> {
    views().get(&context_id).map(|v| Arc::downgrade(&v.surface))
}

pub(crate) fn configured_with(
    context_id: u32,
    surface: &Arc<wgpu::Surface<'static>>,
    device: &wgpu::Device,
) -> Option<wgpu::Device> {
    let mut all = views();
    let view = all.get_mut(&context_id)?;
    if !Arc::ptr_eq(&view.surface, surface) {
        return None;
    }
    view.device
        .replace(device.clone())
        .filter(|before| before != device)
}

#[cfg(any(test, all(feature = "surfaces", target_os = "android")))]
pub(crate) fn set_on_presented(context_id: u32, cb: Option<Arc<dyn Fn() + Send + Sync>>) {
    if let Some(view) = views().get_mut(&context_id) {
        view.on_presented = cb;
    }
}

pub(crate) fn notify_presented(context_id: u32) {
    let cb = views()
        .get(&context_id)
        .and_then(|v| v.on_presented.clone());
    if let Some(cb) = cb {
        cb();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use super::{notify_presented, set_on_presented};

    #[test]
    fn notify_presented_on_missing_view_is_a_noop() {
        let context_id = u32::MAX - 1;
        let calls = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        set_on_presented(
            context_id,
            Some(Arc::new(move || {
                count.fetch_add(1, Ordering::Relaxed);
            })),
        );
        notify_presented(context_id);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
    }

    #[cfg(all(feature = "surfaces", target_os = "macos"))]
    #[test]
    fn on_presented_fires_outside_views_lock_and_detach_clears_it() {
        use objc2_quartz_core::CAMetalLayer;

        use super::{VIEWS, attach, detach};

        struct DetachOnDrop(u32);

        impl Drop for DetachOnDrop {
            fn drop(&mut self) {
                detach(self.0);
            }
        }

        let context_id = u32::MAX - 2;
        let layer = CAMetalLayer::new();
        let pointer = std::ptr::from_ref(&*layer) as *mut std::ffi::c_void;
        // SAFETY: layer is declared before guard, so detach drops the surface before layer drops.
        let surface = unsafe {
            crate::instance::instance()
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(pointer))
        }
        .expect("a surface for the layer");
        attach(context_id, surface, 16, 16);
        let guard = DetachOnDrop(context_id);

        let calls = Arc::new(AtomicUsize::new(0));
        let unlocked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&calls);
        let unlocked_count = Arc::clone(&unlocked);
        set_on_presented(
            context_id,
            Some(Arc::new(move || {
                count.fetch_add(1, Ordering::Relaxed);
                if VIEWS.try_lock().is_some() {
                    unlocked_count.fetch_add(1, Ordering::Relaxed);
                }
            })),
        );

        notify_presented(context_id);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(unlocked.load(Ordering::Relaxed), 1);

        set_on_presented(context_id, None);
        notify_presented(context_id);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        let count = Arc::clone(&calls);
        set_on_presented(
            context_id,
            Some(Arc::new(move || {
                count.fetch_add(1, Ordering::Relaxed);
            })),
        );
        drop(guard);
        notify_presented(context_id);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn weak_surface_on_missing_view_is_none() {
        assert!(super::weak_surface(u32::MAX - 3).is_none());
    }

    #[cfg(all(feature = "surfaces", target_os = "macos"))]
    #[test]
    fn weak_surface_tracks_attached_and_detached_view() {
        use objc2_quartz_core::CAMetalLayer;

        use super::{attach, detach, get, weak_surface};

        struct DetachOnDrop(u32);

        impl Drop for DetachOnDrop {
            fn drop(&mut self) {
                detach(self.0);
            }
        }

        let context_id = u32::MAX - 4;
        assert!(weak_surface(context_id).is_none());

        let layer = CAMetalLayer::new();
        let pointer = std::ptr::from_ref(&*layer) as *mut std::ffi::c_void;
        // SAFETY: layer is declared before guard, so detach drops the surface before layer drops.
        let surface = unsafe {
            crate::instance::instance()
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(pointer))
        }
        .expect("a surface for the layer");
        attach(context_id, surface, 16, 16);
        let guard = DetachOnDrop(context_id);

        let weak = weak_surface(context_id).expect("a weak surface");
        let strong = weak.upgrade().expect("the surface is live");
        assert!(Arc::ptr_eq(&strong, &get(context_id).unwrap().surface));
        drop(strong);

        drop(guard);
        assert!(weak.upgrade().is_none());
        assert!(weak_surface(context_id).is_none());
    }
}
