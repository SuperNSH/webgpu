use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use nsh_core::{JsonValue, prelude::*};
use serde::Deserialize;

use crate::{
    api::device::DeviceEntry,
    convert::parse,
    error::{GpuErrorKind, guard},
    registry::{self, Id},
};

const MAX_QUERIES: u32 = 4096;

#[derive(Clone)]
pub struct QuerySetEntry {
    pub query_set: wgpu::QuerySet,
    pub device: Id,
    pub ty: wgpu::QueryType,
    pub count: u32,
    pub valid: bool,
    pub(crate) destroyed: Arc<AtomicBool>,
}

impl QuerySetEntry {
    pub fn lookup(id: u32) -> Option<Self> {
        registry::get::<QuerySetEntry>(id).ok()
    }

    pub fn destroyed(&self) -> bool {
        self.destroyed.load(Ordering::Relaxed)
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum QueryType {
    Occlusion,
    Timestamp,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct QuerySetDescriptor {
    #[serde(default)]
    label: String,
    #[serde(rename = "type")]
    ty: QueryType,
    count: u32,
}

#[module]
pub struct WgpuQuerySet;

#[module]
impl WgpuQuerySet {
    pub fn create(device: u32, descriptor: JsonValue) -> Result<u32, String> {
        guard(|| {
            let entry = DeviceEntry::get(device)?;
            let desc: QuerySetDescriptor = parse("GPUQuerySetDescriptor", descriptor)?;
            let ty = match desc.ty {
                QueryType::Occlusion => wgpu::QueryType::Occlusion,
                QueryType::Timestamp => wgpu::QueryType::Timestamp,
            };
            let problem = if desc.count > MAX_QUERIES {
                Some(format!(
                    "createQuerySet: count {} is more than {MAX_QUERIES}",
                    desc.count
                ))
            } else if matches!(desc.ty, QueryType::Timestamp)
                && !entry
                    .device
                    .features()
                    .contains(wgpu::Features::TIMESTAMP_QUERY)
            {
                Some(
                    "createQuerySet: \"timestamp\" queries need the \"timestamp-query\" feature"
                        .to_owned(),
                )
            } else {
                None
            };
            let (wgpu_ty, wgpu_count) = match &problem {
                Some(message) => {
                    entry.report(GpuErrorKind::Validation, message.clone());
                    (wgpu::QueryType::Occlusion, 1)
                }
                None => (ty, desc.count.max(1)),
            };
            let query_set = entry.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some(desc.label.as_str()).filter(|l| !l.is_empty()),
                ty: wgpu_ty,
                count: wgpu_count,
            });
            Ok(registry::insert(QuerySetEntry {
                query_set,
                device,
                ty,
                count: desc.count,
                valid: problem.is_none(),
                destroyed: Arc::default(),
            }))
        })
    }

    pub fn destroy(query_set: u32) -> Result<(), String> {
        guard(|| {
            registry::get::<QuerySetEntry>(query_set)?
                .destroyed
                .store(true, Ordering::Relaxed);
            Ok(())
        })
    }
}
