//! The few protobuf messages Antigravity keeps its usage in, read field by field without a
//! schema (`fields` in upstream's `antigravityUsageReader.ts`).

use std::collections::HashMap;

/// A message's fields by number: varints and length-delimited bytes. Fixed 32- and 64-bit
/// fields are skipped, as nothing tern reads uses them.
#[derive(Debug, Default)]
pub struct Fields<'a>(HashMap<u64, Vec<Value<'a>>>);

#[derive(Debug, Clone, Copy)]
pub enum Value<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

/// Why a message could not be read.
#[derive(Debug)]
pub struct Invalid(pub &'static str);

/// JavaScript's `Number.MAX_SAFE_INTEGER`: larger varints are not numbers upstream, so they
/// read as 0 here too.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

fn varint(bytes: &[u8], offset: &mut usize) -> Result<u64, Invalid> {
    let mut value: u64 = 0;
    let mut shift = 0;
    while shift < 70 {
        let Some(&byte) = bytes.get(*offset) else {
            return Err(Invalid("Invalid Antigravity protobuf varint"));
        };
        *offset += 1;
        if shift == 63 && byte > 1 {
            return Err(Invalid("Invalid Antigravity protobuf varint"));
        }
        value |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(value);
        }
        shift += 7;
    }
    Err(Invalid("Invalid Antigravity protobuf varint"))
}

impl<'a> Fields<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Invalid> {
        let mut offset = 0;
        let mut fields: HashMap<u64, Vec<Value<'a>>> = HashMap::new();
        while offset < bytes.len() {
            let tag = varint(bytes, &mut offset)?;
            if tag > MAX_SAFE_INTEGER {
                return Err(Invalid("Invalid protobuf field"));
            }
            let (number, wire) = (tag / 8, tag % 8);
            if number == 0 {
                return Err(Invalid("Invalid protobuf field"));
            }
            let value = match wire {
                0 => Value::Varint(varint(bytes, &mut offset)?),
                1 | 2 | 5 => {
                    let length = match wire {
                        2 => varint(bytes, &mut offset)?,
                        1 => 8,
                        _ => 4,
                    };
                    if length > MAX_SAFE_INTEGER {
                        return Err(Invalid("Invalid protobuf field length"));
                    }
                    let length = usize::try_from(length)
                        .map_err(|_| Invalid("Invalid protobuf field length"))?;
                    if length > bytes.len() - offset {
                        return Err(Invalid("Truncated protobuf field"));
                    }
                    let value = &bytes[offset..offset + length];
                    offset += length;
                    if wire != 2 {
                        continue;
                    }
                    Value::Bytes(value)
                }
                _ => return Err(Invalid("Unsupported protobuf wire type")),
            };
            fields.entry(number).or_default().push(value);
        }
        Ok(Self(fields))
    }

    fn first(&self, key: u64) -> Option<Value<'a>> {
        self.0.get(&key)?.first().copied()
    }

    /// The field's first value as a number; 0 when it is not one.
    pub fn number(&self, key: u64) -> u64 {
        match self.first(key) {
            Some(Value::Varint(value)) if value <= MAX_SAFE_INTEGER => value,
            _ => 0,
        }
    }

    pub fn bytes(&self, key: u64) -> Option<&'a [u8]> {
        match self.first(key)? {
            Value::Bytes(bytes) => Some(bytes),
            Value::Varint(_) => None,
        }
    }

    /// Every value of a repeated field.
    pub fn all(&self, key: u64) -> &[Value<'a>] {
        self.0.get(&key).map_or(&[], Vec::as_slice)
    }

    /// The field as a message; an empty one when it is not there.
    pub fn nested(&self, key: u64) -> Result<Fields<'a>, Invalid> {
        match self.bytes(key) {
            Some(bytes) => Fields::parse(bytes),
            None => Ok(Fields::default()),
        }
    }

    /// The field as trimmed UTF-8 text; empty when it is not there.
    pub fn text(&self, key: u64) -> Result<String, Invalid> {
        match self.bytes(key) {
            Some(bytes) => std::str::from_utf8(bytes)
                .map(|text| text.trim().to_owned())
                .map_err(|_| Invalid("Invalid UTF-8 in Antigravity metadata")),
            None => Ok(String::new()),
        }
    }

    /// A `google.protobuf.Timestamp` as epoch milliseconds, when it has seconds.
    pub fn timestamp(&self) -> Option<i64> {
        let seconds = self.number(1);
        (seconds > 0).then(|| seconds as i64 * 1000 + (self.number(2) / 1_000_000) as i64)
    }
}
