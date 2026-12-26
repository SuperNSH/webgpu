use std::ops::Range;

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

pub(crate) fn swap_red_blue(pixels: &mut [u8]) {
    let pixels = pixels.as_chunks_mut::<4>().0.as_flattened_mut();
    match bytemuck::try_cast_slice_mut::<u8, u32>(pixels) {
        Ok(words) => {
            for word in words {
                let v = u32::from_le(*word);
                let swapped = (v & 0xff00_ff00) | ((v >> 16) & 0xff) | ((v & 0xff) << 16);
                *word = swapped.to_le();
            }
        }
        Err(_) => {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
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
    pub(crate) const SET_BLEND_CONSTANT: u32 = 13;
    pub(crate) const BEGIN_OCCLUSION_QUERY: u32 = 14;
    pub(crate) const END_OCCLUSION_QUERY: u32 = 15;
    pub(crate) const POP_DEBUG_GROUP: u32 = 16;
    pub(crate) const EXECUTE_BUNDLES: u32 = 17;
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

    pub(crate) fn remaining(&self) -> usize {
        self.words.len()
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

    pub(crate) fn offsets(
        &mut self,
        into: &mut SmallVec<[u32; 32]>,
    ) -> Result<Range<usize>, NativeError> {
        let start = into.len();
        let count = self.u32()?;
        for _ in 0..count {
            into.push(self.u32()?);
        }
        Ok(start..into.len())
    }
}

pub(crate) fn unknown_op(op: u32) -> NativeError {
    NativeError::type_error(format!("{op} is not a pass command"))
}

#[cfg(test)]
mod tests {
    use super::swap_red_blue;

    #[test]
    fn red_and_blue_swap_in_place_at_any_alignment() {
        let source: Vec<u8> = (0..4 * 257 + 3).map(|i| (i * 31 % 256) as u8).collect();
        for start in 0..4 {
            let mut data = source[start..].to_vec();
            let pixels = data.len() / 4 * 4;
            let mut expected = data.clone();
            for pixel in expected[..pixels].as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            swap_red_blue(&mut data[..]);
            assert_eq!(data, expected, "offset {start}");
            let mut unaligned = source.clone();
            swap_red_blue(&mut unaligned[start..]);
            let mut expected = source.clone();
            for pixel in expected[start..].as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            assert_eq!(unaligned, expected, "slice at {start}");
        }
    }
}
