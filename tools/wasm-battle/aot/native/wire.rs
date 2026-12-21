use super::heap::{Fields, Slots, ValueMap};
use super::*;
use objects::DirectFields;
use std::rc::Rc;

// 与 ../wire.mjs 共用。编号仅在一个消息内有意义。数值保持 f64 位模式，
// 小整数与常用字段名的引用各占一个字节。容器的内容依首次登记的次序追加。
const UNDEFINED: u8 = 0;
const NULL: u8 = 1;
const FALSE: u8 = 2;
const TRUE: u8 = 3;
const HOLE: u8 = 4;
const DOUBLE: u8 = 5;
const UINT: u8 = 6;
const STRING: u8 = 7;
const OBJECT: u8 = 8;
const DICTIONARY: u8 = 9;
const ARRAY: u8 = 10;
const MAP: u8 = 11;
const SET: u8 = 12;
const REF: u8 = 13;
const WITH_DEFINITIONS: u8 = 14;
const SMALL: u8 = 16;
const SHORT_REF: u8 = 128;

// 记录按字段顺序编码。同一条消息内，首次遇到字段列表时写偶数 2 * 长度及各字段名，
// 后续用奇数 2 * 序号 + 1 引用该列表。只有第一次需要匹配内核中的固定布局。
#[derive(Clone)]
enum Layout {
    Fixed(u16),
    Dynamic(Rc<[V]>),
}

struct Decoder<'a> {
    layouts: Vec<Layout>,
    heap: &'a Heap,
    bytes: &'a [u8],
    values: Vec<(u8, V)>,
}

impl<'a> Decoder<'a> {
    fn graph(&mut self) -> R {
        let mut i = self.values.len();
        let root = self.read()?;
        while i < self.values.len() {
            let (tag, value) = self.values[i];
            self.fill(tag, value)?;
            i += 1;
        }
        Ok(root)
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], V> {
        let (head, rest) = self
            .bytes
            .split_at_checked(n)
            .ok_or_else(|| self.heap.error("Truncated battle data"))?;
        self.bytes = rest;
        Ok(head)
    }

    fn uint(&mut self) -> Result<usize, V> {
        let mut value = 0;
        for shift in (0..=28).step_by(7) {
            let b = self.take(1)?[0];
            if shift == 28 && b > 15 {
                break;
            }
            value |= ((b & 127) as usize) << shift;
            if b < 128 {
                return Ok(value);
            }
        }
        Err(self.heap.error("Invalid battle data length"))
    }

    fn read(&mut self) -> R {
        let tag = self.take(1)?[0];
        let h = self.heap;
        let value = match tag {
            UNDEFINED => return Ok(V::U),
            NULL => return Ok(V::NULL),
            FALSE => return Ok(V::F),
            TRUE => return Ok(V::T),
            DOUBLE => {
                return Ok(V::num(f64::from_le_bytes(
                    self.take(8)?.try_into().unwrap(),
                )))
            }
            UINT => return Ok(V::num(self.uint()? as f64)),
            REF | SHORT_REF..=255 => {
                let id = if tag == REF {
                    self.uint()?
                } else {
                    (tag - SHORT_REF) as usize
                };
                return self
                    .values
                    .get(id)
                    .map(|v| v.1)
                    .ok_or_else(|| h.error("Invalid battle data reference"));
            }
            STRING => {
                let n = u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize;
                let s = std::str::from_utf8(self.take(n)?)
                    .map_err(|_| h.error("Invalid UTF-8 in battle data"))?;
                h.str(s)
            }
            OBJECT | ARRAY | MAP | SET => h.object(&[]),
            DICTIONARY => h.null_object(),
            SMALL.. => return Ok(V::num((tag - SMALL) as f64)),
            _ => return Err(h.error("Unknown battle data tag")),
        };
        self.values.push((tag, value));
        Ok(value)
    }

    fn layout(&mut self, header: usize) -> Result<Layout, V> {
        if header & 1 == 1 {
            return self
                .layouts
                .get(header >> 1)
                .cloned()
                .ok_or_else(|| self.heap.error("Invalid battle data key layout"));
        }
        if header > self.bytes.len() {
            return Err(self.heap.error("Truncated battle data record"));
        }
        let mut keys = Vec::with_capacity(header >> 1);
        let mut seen = ValueMap::default();
        for _ in 0..header >> 1 {
            let key = self.read()?;
            if !key.is_str() || seen.insert(key, ()).is_some() {
                return Err(self.heap.error("Invalid or repeated battle data key"));
            }
            keys.push(key);
        }
        let layout = match records::layout_of(keys.iter().copied()) {
            Some(id) => Layout::Fixed(id),
            None => Layout::Dynamic(keys.into()),
        };
        self.layouts.push(layout.clone());
        Ok(layout)
    }

    fn record(&mut self, header: usize) -> Result<Data, V> {
        match self.layout(header)? {
            Layout::Fixed(id) => {
                let mut values = Slots::filled(V::U, generated::LAYOUTS[id as usize].len());
                for slot in values.iter_mut() {
                    *slot = self.read()?;
                }
                Ok(Data::Record(id, values))
            }
            Layout::Dynamic(keys) => {
                let mut entries = Vec::with_capacity(keys.len());
                for &key in keys.iter() {
                    entries.push((key, self.read()?))
                }
                Ok(Data::Plain(Fields::unique(entries)))
            }
        }
    }

    fn fill(&mut self, tag: u8, object: V) -> Result<(), V> {
        if tag == STRING {
            return Ok(());
        }
        let h = self.heap;
        let n = self.uint()?;
        if (matches!(tag, ARRAY | SET) && n > self.bytes.len())
            || (tag == MAP && n > self.bytes.len() / 2)
        {
            return Err(h.error("Truncated battle data collection"));
        }
        // 引用已经登记。先组好整段字段或集合，再一次写入相应对象。
        let data = match tag {
            ARRAY => {
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    if self.bytes.first() == Some(&HOLE) {
                        self.take(1)?;
                        items.push(V::HOLE);
                    } else {
                        items.push(self.read()?);
                    }
                }
                Data::Collection(Collection::Array(items))
            }
            MAP | SET => Data::Collection(Collection::table_from(tag == SET, n, || self.read())?),
            _ => self.record(n)?,
        };
        h.write(object, |slot| *slot = data);
        Ok(())
    }
}

// 值的编号可能很大，单次输出通常只涉及其中一部分。按页登记已写出的引用。
#[derive(Default)]
struct Pages(Vec<Option<Box<[u32; 256]>>>);

impl Pages {
    #[inline]
    fn entry(&mut self, index: usize) -> &mut u32 {
        let page = index >> 8;
        if self.0.len() <= page {
            self.0.resize_with(page + 1, || None)
        }
        &mut self.0[page].get_or_insert_with(|| Box::new([0; 256]))[index & 255]
    }
}

#[derive(Default)]
struct References {
    strings: Pages,
    objects: Pages,
    next: u32,
}

impl References {
    fn previous(&mut self, value: V) -> Option<usize> {
        let page = if value.is_str() {
            &mut self.strings
        } else {
            &mut self.objects
        };
        let id = page.entry(value.index());
        if *id != 0 {
            return Some((*id - 1) as usize);
        }
        self.next += 1;
        *id = self.next;
        None
    }
}

// 编译时已知的布局按编号直接索引，临时对象按字段列表查找，碰撞时核对所有字段。
#[derive(Default)]
struct Headers {
    fixed: Vec<usize>,
    dynamic: std::collections::HashMap<u32, (Box<[V]>, usize)>,
    next: usize,
}

struct Encoder<'a> {
    heap: &'a Heap,
    bytes: &'a mut Vec<u8>,
    ids: References,
    headers: Headers,
    pending: Vec<(u8, V)>,
}

impl Encoder<'_> {
    fn uint(&mut self, mut n: usize) {
        while n >= 128 {
            self.bytes.push(128 | (n as u8 & 127));
            n >>= 7;
        }
        self.bytes.push(n as u8);
    }

    // 读取容器时只登记子对象。错误消息在归还容器借用后才转成堆上的异常对象。
    fn write(&mut self, value: V) -> Result<(), &'static str> {
        let h = self.heap;
        match value {
            V::U => self.bytes.push(UNDEFINED),
            V::NULL => self.bytes.push(NULL),
            V::F => self.bytes.push(FALSE),
            V::T => self.bytes.push(TRUE),
            _ if value.is_num() => {
                let number = value.number();
                let n = number as u32;
                if number == n as f64 && !number.is_sign_negative() {
                    if n < (SHORT_REF - SMALL) as u32 {
                        self.bytes.push(SMALL + n as u8);
                    } else {
                        self.bytes.push(UINT);
                        self.uint(n as usize);
                    }
                } else {
                    self.bytes.push(DOUBLE);
                    self.bytes.extend(number.to_le_bytes());
                }
            }
            _ => {
                if !value.is_str() && !value.is_ref() {
                    return Err("Unsupported battle data value");
                }
                if let Some(id) = self.ids.previous(value) {
                    if id < SHORT_REF as usize {
                        self.bytes.push(SHORT_REF + id as u8);
                    } else {
                        self.bytes.push(REF);
                        self.uint(id);
                    }
                    return Ok(());
                }
                if value.is_str() {
                    let text = h.text(value);
                    self.bytes.push(STRING);
                    self.bytes.extend((text.len() as u32).to_le_bytes());
                    self.bytes.extend_from_slice(text.as_bytes());
                    return Ok(());
                }
                if h.is_function(value) {
                    return Err("Unsupported battle data value");
                }
                let tag = match h.collection_name(value) {
                    "Array" => ARRAY,
                    "Map" => MAP,
                    "Set" => SET,
                    "" if h.is_null_object(value) => DICTIONARY,
                    "" => OBJECT,
                    _ => return Err("Unsupported battle data collection"),
                };
                self.bytes.push(tag);
                self.pending.push((tag, value));
            }
        }
        Ok(())
    }

    fn fixed_header(&mut self, id: u16) -> Result<(), &'static str> {
        let i = id as usize;
        let headers = &mut self.headers;
        if i >= headers.fixed.len() {
            headers.fixed.resize(i + 1, 0);
        }
        let code = headers.fixed[i];
        if code != 0 {
            self.uint(code);
        } else {
            headers.fixed[i] = 2 * headers.next + 1;
            headers.next += 1;
            let keys = generated::LAYOUTS[i];
            self.uint(2 * keys.len());
            for &key in keys {
                self.write(key)?;
            }
        }
        Ok(())
    }

    fn fields(&mut self, tag: u8, entries: &[(V, V)]) -> Result<(), &'static str> {
        if tag == MAP || tag == SET {
            self.uint(entries.len());
            for &(key, value) in entries {
                if tag == MAP {
                    self.write(key)?;
                }
                self.write(value)?;
            }
            return Ok(());
        }
        let keys = entries.iter().map(|&(key, _)| key);
        let hash = keys.clone().fold(0usize, |hash, key| {
            hash.wrapping_mul(31).wrapping_add(key.index())
        });
        let key = hash as u32;
        let previous = self
            .headers
            .dynamic
            .get(&key)
            .filter(|(names, _)| names.iter().copied().eq(keys.clone()))
            .map(|(_, code)| *code);
        if let Some(code) = previous {
            self.uint(code)
        } else {
            let names: Box<[_]> = keys.collect();
            self.uint(2 * names.len());
            for &name in names.iter() {
                self.write(name)?;
            }
            self.headers
                .dynamic
                .insert(key, (names, 2 * self.headers.next + 1));
            self.headers.next += 1;
        }
        for &(_, value) in entries {
            self.write(value)?;
        }
        Ok(())
    }

    fn contents(&mut self, tag: u8, object: V) -> Result<(), V> {
        let h = self.heap;
        let direct = h.inspect(object, |o| match &o.data {
            Data::Collection(Collection::Array(items)) => {
                self.uint(items.len());
                Some(items.iter().try_for_each(|&item| {
                    if item == V::HOLE {
                        self.bytes.push(HOLE);
                        Ok(())
                    } else {
                        self.write(item)
                    }
                }))
            }
            _ => match o.direct_fields(h)? {
                DirectFields::Dynamic(fields) => Some(self.fields(tag, fields)),
                DirectFields::Fixed(_, values) if values.contains(&V::HOLE) => None,
                DirectFields::Fixed(id, values) => Some(
                    self.fixed_header(id)
                        .and_then(|_| values.iter().try_for_each(|&v| self.write(v))),
                ),
            },
        });
        let result = match direct {
            Some(result) => result,
            None if matches!(tag, MAP | SET) => self.fields(tag, &h.collection_entries(object)),
            None => self.fields(tag, &h.entries(object)?),
        };
        result.map_err(|message| h.error(message))
    }
}

impl Heap {
    pub fn decode(&self, bytes: &[u8]) -> R {
        let mut decoder = Decoder {
            heap: self,
            bytes,
            values: Vec::new(),
            layouts: Vec::new(),
        };
        // 定义段和本场战斗共用对象编号，但有各自的字段布局编号。
        if decoder.bytes.first() == Some(&WITH_DEFINITIONS) {
            decoder.take(1)?;
            decoder.graph()?;
            decoder.layouts.clear();
        }
        let root = decoder.graph()?;
        if !decoder.bytes.is_empty() {
            return Err(self.error("Trailing battle data"));
        }
        Ok(root)
    }

    pub fn encode_into(&self, root: V, bytes: &mut Vec<u8>) -> Result<(), V> {
        bytes.clear();
        let mut encoder = Encoder {
            heap: self,
            bytes,
            ids: References::default(),
            headers: Headers::default(),
            pending: Vec::new(),
        };
        encoder.write(root).map_err(|message| self.error(message))?;
        let mut i = 0;
        while i < encoder.pending.len() {
            let (tag, value) = encoder.pending[i];
            encoder.contents(tag, value)?;
            i += 1;
        }
        Ok(())
    }
}
