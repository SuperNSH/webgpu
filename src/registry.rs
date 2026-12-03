use std::{
    any::Any,
    collections::BTreeMap,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::error::NativeError;

pub type Id = u32;

static OBJECTS: Mutex<BTreeMap<Id, Box<dyn Any + Send>>> = Mutex::new(BTreeMap::new());

static NEXT: AtomicU32 = AtomicU32::new(1);

fn objects() -> MutexGuard<'static, BTreeMap<Id, Box<dyn Any + Send>>> {
    OBJECTS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn next_id() -> Id {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn insert<T: Any + Send>(entry: T) -> Id {
    let id = next_id();
    objects().insert(id, Box::new(entry));
    id
}

pub(crate) fn insert_at<T: Any + Send>(id: Id, entry: T) {
    objects().insert(id, Box::new(entry));
}

fn kind<T>() -> &'static str {
    let name = std::any::type_name::<T>();
    name.rsplit("::").next().unwrap_or(name)
}

pub(crate) fn get<T: Any + Send + Clone>(id: Id) -> Result<T, NativeError> {
    let objects = objects();
    let entry = objects
        .get(&id)
        .ok_or_else(|| NativeError::type_error(format!("no object {id} (released?)")))?;
    entry
        .downcast_ref::<T>()
        .cloned()
        .ok_or_else(|| NativeError::type_error(format!("object {id} is not a {}", kind::<T>())))
}

pub(crate) fn contains(id: Id) -> bool {
    objects().contains_key(&id)
}

pub(crate) fn with_mut<T: Any + Send, R>(
    id: Id,
    f: impl FnOnce(&mut T) -> R,
) -> Result<R, NativeError> {
    let mut objects = objects();
    let entry = objects
        .get_mut(&id)
        .ok_or_else(|| NativeError::type_error(format!("no object {id} (released?)")))?;
    let entry = entry
        .downcast_mut::<T>()
        .ok_or_else(|| NativeError::type_error(format!("object {id} is not a {}", kind::<T>())))?;
    Ok(f(entry))
}

pub(crate) fn release(id: Id) {
    let entry = objects().remove(&id);
    drop(entry);
}

pub(crate) fn take<T: Any + Send>(id: Id) -> Option<T> {
    let mut objects = objects();
    if !objects.get(&id).is_some_and(|e| e.is::<T>()) {
        return None;
    }
    objects
        .remove(&id)
        .and_then(|e| e.downcast::<T>().ok())
        .map(|e| *e)
}

pub(crate) fn find<T: Any + Send, R>(f: impl Fn(&T) -> Option<R>) -> Vec<(Id, R)> {
    objects()
        .iter()
        .filter_map(|(id, e)| Some((*id, f(e.downcast_ref::<T>()?)?)))
        .collect()
}

pub(crate) fn replace<T: Any + Send>(id: Id, entry: T) {
    let old = objects()
        .get_mut(&id)
        .map(|e| std::mem::replace(e, Box::new(entry)));
    drop(old);
}

pub(crate) fn count<T: Any + Send>() -> usize {
    objects().values().filter(|e| e.is::<T>()).count()
}

pub(crate) fn len() -> usize {
    objects().len()
}
