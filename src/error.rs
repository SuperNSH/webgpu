use std::{
    cell::RefCell,
    fmt,
    future::poll_fn,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    task::{Context, Poll, Waker},
};

use nsh_core::prelude::*;
use parking_lot::Mutex;
use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::registry::Id;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorName {
    TypeError,
    RangeError,
    OperationError,
    AbortError,
    InvalidStateError,
    Unsupported,
}

impl ErrorName {
    fn as_str(self) -> &'static str {
        match self {
            ErrorName::TypeError => "TypeError",
            ErrorName::RangeError => "RangeError",
            ErrorName::OperationError => "OperationError",
            ErrorName::AbortError => "AbortError",
            ErrorName::InvalidStateError => "InvalidStateError",
            ErrorName::Unsupported => "ERR_WEBGPU_UNSUPPORTED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeError {
    pub name: ErrorName,
    pub message: String,
}

impl NativeError {
    pub fn new(name: ErrorName, message: impl Into<String>) -> Self {
        Self {
            name,
            message: message.into(),
        }
    }

    pub fn type_error(message: impl Into<String>) -> Self {
        Self::new(ErrorName::TypeError, message)
    }

    pub fn operation(message: impl Into<String>) -> Self {
        Self::new(ErrorName::OperationError, message)
    }

    pub fn unsupported(what: &str) -> Self {
        Self::new(
            ErrorName::Unsupported,
            format!("{what} is not supported by nsh-webgpu (see docs/parity.md)"),
        )
    }
}

impl fmt::Display for NativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name.as_str(), self.message)
    }
}

impl From<NativeError> for String {
    fn from(e: NativeError) -> Self {
        e.to_string()
    }
}

pub type NativeResult<T> = Result<T, String>;

pub(crate) fn guard<T>(f: impl FnOnce() -> Result<T, NativeError>) -> NativeResult<T> {
    caught(f).map_err(String::from)
}

pub(crate) fn caught<T>(f: impl FnOnce() -> Result<T, NativeError>) -> Result<T, NativeError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("a panic in wgpu");
            Err(NativeError::operation(format!("wgpu: {message}")))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuErrorKind {
    Validation,
    OutOfMemory,
    Internal,
}

impl GpuErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GpuErrorKind::Validation => "validation",
            GpuErrorKind::OutOfMemory => "out-of-memory",
            GpuErrorKind::Internal => "internal",
        }
    }

    pub fn parse(name: &str) -> Result<Self, NativeError> {
        match name {
            "validation" => Ok(GpuErrorKind::Validation),
            "out-of-memory" => Ok(GpuErrorKind::OutOfMemory),
            "internal" => Ok(GpuErrorKind::Internal),
            other => Err(NativeError::type_error(format!(
                "'{other}' is not a valid GPUErrorFilter"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuError {
    pub kind: GpuErrorKind,
    pub message: String,
}

impl From<wgpu::Error> for GpuError {
    fn from(e: wgpu::Error) -> Self {
        let (kind, message) = match e {
            wgpu::Error::OutOfMemory { source } => (GpuErrorKind::OutOfMemory, source.to_string()),
            wgpu::Error::Validation { description, .. } => (GpuErrorKind::Validation, description),
            wgpu::Error::Internal { description, .. } => (GpuErrorKind::Internal, description),
        };
        GpuError { kind, message }
    }
}

#[derive(Debug)]
struct Scope {
    filter: GpuErrorKind,
    error: Option<GpuError>,
}

#[derive(Debug)]
pub(crate) struct ErrorSink {
    device: Id,
    scopes: Mutex<Vec<Scope>>,
    pending: Mutex<Vec<GpuError>>,
    silenced: AtomicBool,
    waiting: Mutex<Vec<Waker>>,
    closed: AtomicBool,
    lost_sent: AtomicBool,
    watcher: AtomicU64,
    forced_loss: AtomicBool,
}

pub(crate) type Events = (Vec<GpuError>, Option<(String, String)>);

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)]
    static UNCAPTURED: RefCell<FxHashMap<Id, Callback<(String, String)>>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
    #[allow(clippy::missing_const_for_thread_local)]
    static LOST: RefCell<FxHashMap<Id, Callback<(String, String)>>> =
        const { RefCell::new(FxHashMap::with_hasher(FxBuildHasher)) };
}

pub(crate) fn post_lost(device: Id, info: (String, String)) -> bool {
    LOST.try_with(|l| {
        l.borrow_mut()
            .remove(&device)
            .map(|listener| listener.post(info))
    })
    .ok()
    .flatten()
    .is_some()
}

impl ErrorSink {
    pub(crate) fn new(device: Id) -> Arc<Self> {
        Arc::new(Self {
            device,
            scopes: Mutex::new(Vec::new()),
            pending: Mutex::new(Vec::new()),
            silenced: AtomicBool::new(false),
            waiting: Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            lost_sent: AtomicBool::new(false),
            watcher: AtomicU64::new(0),
            forced_loss: AtomicBool::new(false),
        })
    }

    pub(crate) fn report(&self, error: GpuError) {
        {
            let mut scopes = self.scopes.lock();
            if let Some(scope) = scopes.iter_mut().rev().find(|s| s.filter == error.kind) {
                scope.error.get_or_insert(error);
                return;
            }
        }
        if self.silenced.load(Ordering::Relaxed) {
            return;
        }
        let delivered = UNCAPTURED
            .try_with(|listeners| {
                listeners.borrow().get(&self.device).map(|listener| {
                    listener.post((error.kind.as_str().to_owned(), error.message.clone()));
                })
            })
            .ok()
            .flatten()
            .is_some();
        if !delivered {
            self.pending.lock().push(error);
            self.wake();
        }
    }

    pub(crate) fn device(&self) -> Id {
        self.device
    }

    pub(crate) fn force_loss(&self) {
        self.forced_loss.store(true, Ordering::SeqCst);
        self.silence();
    }

    pub(crate) fn forced_loss(&self) -> bool {
        self.forced_loss.load(Ordering::SeqCst)
    }

    pub(crate) fn wake(&self) {
        let waiting = std::mem::take(&mut *self.waiting.lock());
        waiting.into_iter().for_each(Waker::wake);
    }

    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.wake();
    }

    pub(crate) fn poll_events(
        &self,
        lost: &Mutex<Option<(String, String)>>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Events>> {
        let mut waiting = self.waiting.lock();
        let errors = self.take_pending();
        let lost = lost
            .lock()
            .clone()
            .filter(|_| !self.lost_sent.swap(true, Ordering::SeqCst));
        if !errors.is_empty() || lost.is_some() {
            Poll::Ready(Some((errors, lost)))
        } else if self.closed.load(Ordering::SeqCst) {
            Poll::Ready(None)
        } else {
            if !waiting.iter().any(|w| w.will_wake(cx.waker())) {
                waiting.push(cx.waker().clone());
            }
            Poll::Pending
        }
    }

    pub(crate) fn push(&self, filter: GpuErrorKind) {
        self.scopes.lock().push(Scope {
            filter,
            error: None,
        });
    }

    pub(crate) fn pop(&self) -> Result<Option<GpuError>, NativeError> {
        self.scopes
            .lock()
            .pop()
            .map(|s| s.error)
            .ok_or_else(|| NativeError::operation("popErrorScope: the error scope stack is empty"))
    }

    pub(crate) fn take_pending(&self) -> Vec<GpuError> {
        std::mem::take(&mut *self.pending.lock())
    }

    pub(crate) fn listen(device: Id, listener: Callback<(String, String)>) {
        UNCAPTURED.with(|l| l.borrow_mut().insert(device, listener));
    }

    pub(crate) fn forget(device: Id) {
        let listener = UNCAPTURED
            .try_with(|l| l.borrow_mut().remove(&device))
            .ok()
            .flatten();
        drop(listener);
        let listener = LOST
            .try_with(|l| l.borrow_mut().remove(&device))
            .ok()
            .flatten();
        drop(listener);
    }

    pub(crate) fn watch(self: &Arc<Self>, lost: Arc<Mutex<Option<(String, String)>>>) {
        let watcher = self.watcher.fetch_add(1, Ordering::SeqCst) + 1;
        self.wake();
        let sink = Arc::clone(self);
        Owner::detached().run(|| {
            spawn(async move {
                let next = |cx: &mut Context<'_>| {
                    if sink.watcher.load(Ordering::SeqCst) == watcher {
                        sink.poll_events(&lost, cx)
                    } else {
                        Poll::Ready(None)
                    }
                };
                while let Some((errors, lost_now)) = poll_fn(next).await {
                    sink.deliver(errors, lost_now);
                }
            });
        });
    }

    fn deliver(&self, errors: Vec<GpuError>, lost: Option<(String, String)>) {
        UNCAPTURED.with(|listeners| {
            if let Some(listener) = listeners.borrow().get(&self.device) {
                for error in errors {
                    listener.post((error.kind.as_str().to_owned(), error.message));
                }
            }
        });
        if let Some(info) = lost {
            post_lost(self.device, info);
        }
    }

    pub(crate) fn listen_lost(device: Id, listener: Callback<(String, String)>) {
        LOST.with(|l| l.borrow_mut().insert(device, listener));
    }

    pub(crate) fn silence(&self) {
        self.silenced.store(true, Ordering::Relaxed);
        drop(self.take_pending());
    }

    pub(crate) fn install(self: &Arc<Self>, device: &wgpu::Device) {
        let sink = Arc::clone(self);
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| sink.report(e.into())));
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PipelineError {
    pub(crate) reason: &'static str,
    pub(crate) message: String,
}

impl PipelineError {
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "error": { "reason": self.reason, "message": self.message } })
    }
}

// why: naga's HLSL writer cannot emit a var<immediate> that is not a struct (gfx-rs/wgpu#5683).
fn explain_internal(message: String) -> (GpuErrorKind, String) {
    if message.contains("has non-struct type") {
        let message = format!(
            "Direct3D 12 needs a struct type for var<immediate>; wrap the type, as in struct Immediates {{ value: vec4u }} ({message})"
        );
        (GpuErrorKind::Validation, message)
    } else {
        (GpuErrorKind::Internal, message)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn explaining_internal_errors<T>(
    device: &wgpu::Device,
    f: impl FnOnce() -> T,
) -> (T, Option<(GpuErrorKind, String)>) {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let made = f();
    let error = pollster::block_on(internal.pop())
        .map(|error| explain_internal(GpuError::from(error).message));
    (made, error)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn explaining_internal_errors<T>(
    _device: &wgpu::Device,
    f: impl FnOnce() -> T,
) -> (T, Option<(GpuErrorKind, String)>) {
    (f(), None)
}

pub(crate) fn in_pipeline_scopes<T>(
    device: &wgpu::Device,
    f: impl FnOnce() -> T,
) -> Result<T, PipelineError> {
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let made = catch_unwind(AssertUnwindSafe(f));
    let internal = pollster::block_on(internal.pop());
    let validation = pollster::block_on(validation.pop());
    let made = made.map_err(|panic| PipelineError {
        reason: "internal",
        message: panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_else(|| "a panic in wgpu".to_owned()),
    })?;
    if let Some(error) = validation {
        return Err(PipelineError {
            reason: "validation",
            message: GpuError::from(error).message,
        });
    }
    if let Some(error) = internal {
        return Err(PipelineError {
            reason: "internal",
            message: explain_internal(GpuError::from(error).message).1,
        });
    }
    Ok(made)
}
