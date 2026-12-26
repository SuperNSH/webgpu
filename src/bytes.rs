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
    pub(crate) const MASK: u32 = 0xff;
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

pub(crate) mod flag {
    pub(crate) const HAS_GROUP: u32 = 1 << 8;
    pub(crate) const HAS_BUFFER: u32 = 1 << 8;
    pub(crate) const IS_UINT32: u32 = 1 << 8;
    pub(crate) const HAS_SIZE: u32 = 1 << 9;
    pub(crate) const HAS_INSTANCE_COUNT: u32 = 1 << 8;
    pub(crate) const HAS_FIRST_VERTEX: u32 = 1 << 9;
    pub(crate) const HAS_FIRST_INSTANCE: u32 = 1 << 10;
    pub(crate) const HAS_FIRST_INDEX: u32 = 1 << 9;
    pub(crate) const HAS_BASE_VERTEX: u32 = 1 << 10;
    pub(crate) const HAS_INDEXED_FIRST_INSTANCE: u32 = 1 << 11;
    pub(crate) const HAS_Y: u32 = 1 << 8;
    pub(crate) const HAS_Z: u32 = 1 << 9;
}

pub(crate) struct Batch<'a> {
    words: std::slice::Iter<'a, [u8; 4]>,
}

impl<'a> Batch<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Result<Self, NativeError> {
        if !bytes.len().is_multiple_of(4) {
            return Err(NativeError::type_error(format!(
                "a pass command batch length ({}) is not a multiple of 4",
                bytes.len()
            )));
        }
        Ok(Self {
            words: bytes.as_chunks::<4>().0.iter(),
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.len() == 0
    }

    pub(crate) fn remaining(&self) -> usize {
        self.words.len()
    }

    fn word(&mut self) -> Result<[u8; 4], NativeError> {
        self.words
            .next()
            .copied()
            .ok_or_else(|| NativeError::type_error("a pass command batch ended early"))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, NativeError> {
        self.word().map(u32::from_ne_bytes)
    }

    pub(crate) fn i32(&mut self) -> Result<i32, NativeError> {
        self.word().map(i32::from_ne_bytes)
    }

    pub(crate) fn f32(&mut self) -> Result<f32, NativeError> {
        self.word().map(f32::from_ne_bytes)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, NativeError> {
        let lo = u64::from(self.u32()?);
        let hi = u64::from(self.u32()?);
        Ok(lo | (hi << 32))
    }

    pub(crate) fn f64(&mut self) -> Result<f64, NativeError> {
        let lo = self.word()?;
        let hi = self.word()?;
        let mut bytes = [0u8; 8];
        bytes[..4].copy_from_slice(&lo);
        bytes[4..].copy_from_slice(&hi);
        Ok(f64::from_ne_bytes(bytes))
    }

    pub(crate) fn offsets(
        &mut self,
        into: &mut SmallVec<[u32; 32]>,
    ) -> Result<Range<usize>, NativeError> {
        let start = into.len();
        let count = self.u32()? as usize;
        if count > self.remaining() {
            return Err(NativeError::type_error("a pass command batch ended early"));
        }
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
    use smallvec::SmallVec;

    use super::{Batch, swap_red_blue};
    use crate::error::ErrorName;

    fn words_bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_ne_bytes()).collect()
    }

    fn f64_words(value: f64) -> [u32; 2] {
        let bytes = value.to_ne_bytes();
        [
            u32::from_ne_bytes(bytes[..4].try_into().unwrap()),
            u32::from_ne_bytes(bytes[4..].try_into().unwrap()),
        ]
    }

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

    #[test]
    fn batch_rejects_trailing_bytes_not_multiple_of_four() {
        for len in [1usize, 2, 3, 5, 7] {
            let bytes = vec![0u8; len];
            let err = Batch::new(&bytes).err().expect("expected error");
            assert_eq!(err.name, ErrorName::TypeError, "len={len}");
        }
        assert!(Batch::new(&[]).unwrap().is_empty());
    }

    #[test]
    fn batch_reads_typed_boundaries_and_unaligned_f64() {
        let big_u64 = (1u64 << 32) + 0x1234_5678;
        let sample_f64_odd = -1234.5678_9012_345f64;
        let sample_f64_even = 9876.5432_1098_765f64;
        let sample_f32 = 3.25f32;
        let odd_pair = f64_words(sample_f64_odd);
        let even_pair = f64_words(sample_f64_even);
        let words = [
            u32::MAX,
            odd_pair[0],
            odd_pair[1],
            i32::MIN as u32,
            (-1i32) as u32,
            sample_f32.to_bits(),
            big_u64 as u32,
            (big_u64 >> 32) as u32,
            even_pair[0],
            even_pair[1],
            2,
            10,
            20,
        ];
        let bytes = words_bytes(&words);
        let mut batch = Batch::new(&bytes).unwrap();
        assert_eq!(batch.u32().unwrap(), u32::MAX);
        assert_eq!(batch.f64().unwrap().to_bits(), sample_f64_odd.to_bits());
        assert_eq!(batch.i32().unwrap(), i32::MIN);
        assert_eq!(batch.i32().unwrap(), -1);
        assert_eq!(batch.f32().unwrap().to_bits(), sample_f32.to_bits());
        assert_eq!(batch.u64().unwrap(), big_u64);
        assert_eq!(batch.f64().unwrap().to_bits(), sample_f64_even.to_bits());
        let mut into = SmallVec::new();
        assert_eq!(batch.offsets(&mut into).unwrap(), 0..2);
        assert_eq!(into.as_slice(), &[10, 20]);
        assert!(batch.is_empty());

        let short = words_bytes(&[3, 1, 2]);
        let mut short_batch = Batch::new(&short).unwrap();
        let mut partial = SmallVec::new();
        assert_eq!(
            short_batch.offsets(&mut partial).unwrap_err().name,
            ErrorName::TypeError
        );
        assert!(partial.is_empty());
    }
}
