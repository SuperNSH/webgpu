use nsh_core::{
    element::{JsClass, JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};
use smallvec::SmallVec;

use crate::error::NativeError;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bytes(pub Vec<u8>);

impl JsValue for Bytes {
    fn ts_type(_types: &mut TsTypes) -> String {
        "ArrayBuffer | ArrayBufferView".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        value
            .as_buffer()
            .map(Bytes)
            .ok_or_else(|| value.expected("an ArrayBuffer or ArrayBufferView"))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        Ok(JsOwned::new(host, host.new_bytes(&self.0)?))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DynamicOffsets(pub SmallVec<[u32; 8]>);

impl JsValue for DynamicOffsets {
    fn ts_type(_types: &mut TsTypes) -> String {
        "Uint32Array | number[]".into()
    }

    fn from_js(value: JsIn<'_>) -> Result<Self, PropError> {
        if value.class() == Some(JsClass::View("Uint32Array")) {
            let bytes = value
                .as_buffer()
                .ok_or_else(|| value.expected("a Uint32Array"))?;
            let (words, _) = bytes.as_chunks::<4>();
            return Ok(Self(words.iter().map(|w| u32::from_ne_bytes(*w)).collect()));
        }
        Vec::<u32>::from_js(value).map(|v| Self(SmallVec::from_vec(v)))
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_vec().to_js(host)
    }
}

pub(crate) mod op {
    pub(crate) const SET_PIPELINE: u32 = 0;
    pub(crate) const SET_BIND_GROUP: u32 = 1;
    pub(crate) const SET_VERTEX_BUFFER: u32 = 2;
    pub(crate) const SET_INDEX_BUFFER: u32 = 3;
    pub(crate) const DRAW: u32 = 4;
    pub(crate) const DRAW_INDEXED: u32 = 5;
    pub(crate) const DRAW_INDIRECT: u32 = 6;
    pub(crate) const DRAW_INDEXED_INDIRECT: u32 = 7;
    pub(crate) const SET_VIEWPORT: u32 = 8;
    pub(crate) const SET_SCISSOR_RECT: u32 = 9;
    pub(crate) const SET_STENCIL_REFERENCE: u32 = 10;
    pub(crate) const DISPATCH: u32 = 11;
    pub(crate) const DISPATCH_INDIRECT: u32 = 12;
}

pub(crate) struct Batch<'a> {
    words: std::slice::Iter<'a, [u8; 8]>,
}

impl<'a> Batch<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            words: bytes.as_chunks::<8>().0.iter(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.len() == 0
    }

    pub(crate) fn f64(&mut self) -> Result<f64, NativeError> {
        let word = self
            .words
            .next()
            .ok_or_else(|| NativeError::type_error("a pass command batch ended early"))?;
        Ok(f64::from_ne_bytes(*word))
    }

    pub(crate) fn opt_f64(&mut self) -> Result<Option<f64>, NativeError> {
        self.f64().map(|w| Some(w).filter(|w| !w.is_nan()))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, NativeError> {
        self.f64().map(|w| w as u32)
    }

    pub(crate) fn opt_u32(&mut self) -> Result<Option<u32>, NativeError> {
        self.opt_f64().map(|w| w.map(|w| w as u32))
    }

    pub(crate) fn opt_i32(&mut self) -> Result<Option<i32>, NativeError> {
        self.opt_f64().map(|w| w.map(|w| w as i32))
    }

    pub(crate) fn offsets(&mut self, into: &mut SmallVec<[u32; 8]>) -> Result<(), NativeError> {
        into.clear();
        for _ in 0..self.u32()? {
            into.push(self.u32()?);
        }
        Ok(())
    }
}

pub(crate) fn unknown_op(op: u32) -> NativeError {
    NativeError::type_error(format!("{op} is not a pass command"))
}
