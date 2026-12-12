use nsh_core::{
    element::{JsClass, JsHost, JsIn, JsOwned, PropError, TsTypes},
    prelude::*,
};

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
pub struct DynamicOffsets(pub Vec<u32>);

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
        Vec::<u32>::from_js(value).map(Self)
    }

    fn to_js<'a>(&self, host: &'a dyn JsHost) -> Result<JsOwned<'a>, PropError> {
        self.0.to_js(host)
    }
}
