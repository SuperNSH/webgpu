use std::{
    any::type_name,
    collections::VecDeque,
    sync::{RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use crate::{
    api::{
        adapter::AdapterEntry, bind_group::BindGroupEntry, bind_group_layout::BindGroupLayoutEntry,
        buffer::BufferEntry, command_buffer::CommandBufferEntry,
        command_encoder::CommandEncoderEntry, compute_pass_encoder::ComputePassEntry,
        compute_pipeline::ComputePipelineEntry, device::DeviceEntry,
        external_texture::ExternalTextureEntry, image_bitmap::ImageBitmapEntry,
        pipeline_layout::PipelineLayoutEntry, query_set::QuerySetEntry,
        render_bundle::RenderBundleEntry, render_bundle_encoder::RenderBundleEncoderEntry,
        render_pass_encoder::RenderPassEntry, render_pipeline::RenderPipelineEntry,
        sampler::SamplerEntry, shader_module::ShaderModuleEntry, texture::TextureEntry,
        texture_view::TextureViewEntry,
    },
    error::NativeError,
};

pub type Id = u32;

const INDEX_BITS: u32 = 19;
const GENERATION_BITS: u32 = 8;
const INDEX_MASK: u32 = (1 << INDEX_BITS) - 1;
const GENERATION_MASK: u32 = (1 << GENERATION_BITS) - 1;
const TAG_SHIFT: u32 = INDEX_BITS + GENERATION_BITS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key {
    tag: u32,
    generation: u32,
    index: u32,
}

impl Key {
    fn of(id: Id) -> Self {
        Self {
            tag: id >> TAG_SHIFT,
            generation: (id >> INDEX_BITS) & GENERATION_MASK,
            index: id & INDEX_MASK,
        }
    }

    fn id(self) -> Id {
        (self.tag << TAG_SHIFT) | (self.generation << INDEX_BITS) | self.index
    }
}

struct Slot<T> {
    generation: u32,
    value: Option<T>,
}

pub(crate) struct Slab<T> {
    slots: Vec<Slot<T>>,
    free: VecDeque<u32>,
    live: usize,
}

impl<T> Slab<T> {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: VecDeque::new(),
            live: 0,
        }
    }

    fn reserve(&mut self, tag: u32) -> Id {
        let index = match self.free.pop_front() {
            Some(index) => index,
            None => {
                let index = self.slots.len() as u32;
                assert!(
                    index <= INDEX_MASK,
                    "nsh-webgpu: too many live objects of one kind"
                );
                self.slots.push(Slot {
                    generation: 0,
                    value: None,
                });
                index
            }
        };
        let slot = &mut self.slots[index as usize];
        slot.generation = match (slot.generation + 1) & GENERATION_MASK {
            0 => 1,
            next => next,
        };
        Key {
            tag,
            generation: slot.generation,
            index,
        }
        .id()
    }

    fn slot(&self, key: Key) -> Option<&Slot<T>> {
        self.slots
            .get(key.index as usize)
            .filter(|s| s.generation == key.generation)
    }

    fn slot_mut(&mut self, key: Key) -> Option<&mut Slot<T>> {
        self.slots
            .get_mut(key.index as usize)
            .filter(|s| s.generation == key.generation)
    }

    fn get(&self, key: Key) -> Option<&T> {
        self.slot(key)?.value.as_ref()
    }

    fn get_mut(&mut self, key: Key) -> Option<&mut T> {
        self.slot_mut(key)?.value.as_mut()
    }

    fn fill(&mut self, key: Key, value: T) -> Option<T> {
        let slot = self.slot_mut(key)?;
        let old = slot.value.replace(value);
        if old.is_none() {
            self.live += 1;
        }
        old
    }

    fn remove(&mut self, key: Key) -> Option<T> {
        let value = self.slot_mut(key)?.value.take()?;
        self.live -= 1;
        self.free.push_back(key.index);
        Some(value)
    }
}

pub(crate) struct Table<T>(RwLock<Slab<T>>);

impl<T> Table<T> {
    pub(crate) const fn new() -> Self {
        Self(RwLock::new(Slab::new()))
    }

    fn read(&self) -> RwLockReadGuard<'_, Slab<T>> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Slab<T>> {
        self.0.write().unwrap_or_else(|e| e.into_inner())
    }
}

pub(crate) trait Entry: Sized + Send + Sync + 'static {
    const TAG: u32;
    fn table() -> &'static Table<Self>;
}

trait Erased: Sync {
    fn release(&self, key: Key);
    fn contains(&self, key: Key) -> bool;
    fn len(&self) -> usize;
}

impl<T: Send + Sync> Erased for Table<T> {
    fn release(&self, key: Key) {
        let value = self.write().remove(key);
        drop(value);
    }

    fn contains(&self, key: Key) -> bool {
        self.read().get(key).is_some()
    }

    fn len(&self) -> usize {
        self.read().live
    }
}

macro_rules! entries {
    ($($tag:literal => $ty:ty),* $(,)?) => {
        $(impl Entry for $ty {
            const TAG: u32 = $tag;
            fn table() -> &'static Table<Self> {
                static TABLE: Table<$ty> = Table::new();
                &TABLE
            }
        })*

        fn erased(tag: u32) -> Option<&'static dyn Erased> {
            match tag {
                $($tag => Some(<$ty as Entry>::table()),)*
                _ => None,
            }
        }

        fn every_table() -> impl Iterator<Item = &'static dyn Erased> {
            [$(<$ty as Entry>::table() as &'static dyn Erased),*].into_iter()
        }
    };
}

entries! {
    0 => AdapterEntry,
    1 => DeviceEntry,
    2 => BufferEntry,
    3 => TextureEntry,
    4 => TextureViewEntry,
    5 => SamplerEntry,
    6 => BindGroupLayoutEntry,
    7 => BindGroupEntry,
    8 => PipelineLayoutEntry,
    9 => ShaderModuleEntry,
    10 => RenderPipelineEntry,
    11 => ComputePipelineEntry,
    12 => CommandEncoderEntry,
    13 => RenderPassEntry,
    14 => ComputePassEntry,
    15 => CommandBufferEntry,
    16 => RenderBundleEncoderEntry,
    17 => RenderBundleEntry,
    18 => QuerySetEntry,
    19 => ExternalTextureEntry,
    20 => ImageBitmapEntry,
}

fn kind<T>() -> &'static str {
    let name = type_name::<T>();
    name.rsplit("::").next().unwrap_or(name)
}

fn missing<T>(id: Id) -> NativeError {
    if contains(id) {
        NativeError::type_error(format!("object {id} is not a {}", kind::<T>()))
    } else {
        NativeError::type_error(format!("no object {id} (released?)"))
    }
}

fn key_of<T: Entry>(id: Id) -> Option<Key> {
    Some(Key::of(id)).filter(|key| key.tag == T::TAG)
}

pub(crate) fn insert<T: Entry>(entry: T) -> Id {
    insert_with(|_| entry)
}

pub(crate) fn insert_with<T: Entry>(make: impl FnOnce(Id) -> T) -> Id {
    let id = T::table().write().reserve(T::TAG);
    let entry = make(id);
    let old = T::table().write().fill(Key::of(id), entry);
    drop(old);
    id
}

pub(crate) fn get<T: Entry + Clone>(id: Id) -> Result<T, NativeError> {
    key_of::<T>(id)
        .and_then(|key| T::table().read().get(key).cloned())
        .ok_or_else(|| missing::<T>(id))
}

pub(crate) fn contains(id: Id) -> bool {
    let key = Key::of(id);
    erased(key.tag).is_some_and(|table| table.contains(key))
}

pub(crate) fn with_mut<T: Entry, R>(id: Id, f: impl FnOnce(&mut T) -> R) -> Result<R, NativeError> {
    let Some(key) = key_of::<T>(id) else {
        return Err(missing::<T>(id));
    };
    let mut table = T::table().write();
    match table.get_mut(key) {
        Some(entry) => Ok(f(entry)),
        None => {
            drop(table);
            Err(missing::<T>(id))
        }
    }
}

pub(crate) fn release(id: Id) {
    let key = Key::of(id);
    if let Some(table) = erased(key.tag) {
        table.release(key);
    }
}

pub(crate) fn take<T: Entry>(id: Id) -> Option<T> {
    let key = key_of::<T>(id)?;
    T::table().write().remove(key)
}

pub(crate) fn find<T: Entry, R>(f: impl Fn(&T) -> Option<R>) -> Vec<(Id, R)> {
    let table = T::table().read();
    table
        .slots
        .iter()
        .zip(0..)
        .filter_map(|(slot, index)| {
            let found = f(slot.value.as_ref()?)?;
            let key = Key {
                tag: T::TAG,
                generation: slot.generation,
                index,
            };
            Some((key.id(), found))
        })
        .collect()
}

pub(crate) fn replace<T: Entry>(id: Id, entry: T) {
    let Some(key) = key_of::<T>(id) else {
        return;
    };
    let mut table = T::table().write();
    let old = match table.get_mut(key) {
        Some(slot) => Some(std::mem::replace(slot, entry)),
        None => None,
    };
    drop(table);
    drop(old);
}

pub(crate) fn count<T: Entry>() -> usize {
    T::table().read().live
}

pub(crate) fn len() -> usize {
    every_table().map(|table| table.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_packs_its_tag_generation_and_index() {
        let key = Key {
            tag: 20,
            generation: GENERATION_MASK,
            index: INDEX_MASK,
        };
        assert_eq!(Key::of(key.id()), key);
        assert_ne!(key.id(), 0);
    }

    #[test]
    fn a_released_slot_comes_back_with_a_new_generation() {
        let mut slab = Slab::<u8>::new();
        let first = slab.reserve(3);
        assert_eq!(slab.fill(Key::of(first), 1), None);
        assert_eq!(slab.remove(Key::of(first)), Some(1));
        let second = slab.reserve(3);
        assert_eq!(Key::of(second).index, Key::of(first).index);
        assert_ne!(second, first);
        assert_eq!(slab.get(Key::of(first)), None);
        slab.fill(Key::of(second), 2);
        assert_eq!(slab.get(Key::of(second)), Some(&2));
        assert_eq!(slab.live, 1);
    }

    #[test]
    fn a_generation_skips_zero_when_it_wraps() {
        let mut slab = Slab::<()>::new();
        for _ in 0..=GENERATION_MASK + 1 {
            let id = slab.reserve(0);
            assert_ne!(Key::of(id).generation, 0);
            slab.fill(Key::of(id), ());
            slab.remove(Key::of(id));
        }
    }
}
