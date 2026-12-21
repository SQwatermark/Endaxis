use super::*;
use std::cmp::Ordering;

impl Heap {
    pub fn num(&self, v: V) -> f64 {
        if v.is_num() {
            return v.number();
        }
        if v.is_str() {
            let s = self.text(v);
            return if s.trim().is_empty() {
                0.
            } else {
                s.trim().parse().unwrap_or(f64::NAN)
            };
        }
        match v {
            V::NULL | V::F => 0.,
            V::T => 1.,
            _ => f64::NAN,
        }
    }
    pub fn int(&self, v: V) -> i32 {
        (self.num(v).trunc() % 4294967296.) as i64 as i32
    }
    #[inline]
    pub fn truth(&self, v: V) -> bool {
        if v.is_num() {
            return v.number() != 0. && !v.number().is_nan();
        }
        !matches!(v, V::F | V::U | V::NULL | V::HOLE) && v != V::text(0)
    }
    #[inline]
    pub fn eq(&self, a: V, b: V) -> bool {
        if a.is_num() {
            a.number() == b.number()
        } else {
            a == b
        }
    }
    pub fn loose(&self, a: V, b: V) -> bool {
        if a.is_nullish() || b.is_nullish() {
            return a.is_nullish() && b.is_nullish();
        }
        if a.is_ref() || b.is_ref() || a.is_str() && b.is_str() {
            return a == b;
        }
        self.num(a) == self.num(b)
    }
    pub fn type_of(&self, v: V) -> V {
        self.str(if v.is_num() {
            "number"
        } else if v.is_str() {
            "string"
        } else if v.is_ref() {
            if self.is_function(v) {
                "function"
            } else if self.read(v, |d| matches!(d, Data::Symbol)) {
                "symbol"
            } else {
                "object"
            }
        } else if v == V::NULL {
            "object"
        } else if v == V::U {
            "undefined"
        } else {
            "boolean"
        })
    }
    #[inline]
    pub fn compare(&self, a: V, b: V, op: &str) -> bool {
        let cmp = if a.is_str() && b.is_str() {
            Some(self.text(a).encode_utf16().cmp(self.text(b).encode_utf16()))
        } else {
            self.num(a).partial_cmp(&self.num(b))
        };
        match cmp {
            Some(Ordering::Less) => op == "<" || op == "<=",
            Some(Ordering::Greater) => op == ">" || op == ">=",
            Some(Ordering::Equal) => op == "<=" || op == ">=",
            None => false,
        }
    }
    pub fn add(&self, a: V, b: V) -> V {
        if a.is_str() || b.is_str() {
            self.concat(&[a, b])
        } else {
            V::num(self.num(a) + self.num(b))
        }
    }
    pub fn concat(&self, args: &[V]) -> V {
        let mut output = String::new();
        for &v in args {
            if v.is_str() {
                output.push_str(&self.text(v));
            } else {
                output.push_str(&self.string(v));
            }
        }
        self.str(&output)
    }
    pub fn string(&self, v: V) -> String {
        match v {
            V::T => "true".into(),
            V::F => "false".into(),
            V::U | V::HOLE => "undefined".into(),
            V::NULL => "null".into(),
            _ if v.is_num() => self.number_text(v.number()),
            _ if v.is_str() => self.text(v).to_string(),
            _ if self.collection_name(v) == "Array" => self
                .array_values(v)
                .into_iter()
                .map(|v| {
                    if v.is_nullish() || v == V::HOLE {
                        String::new()
                    } else {
                        self.string(v)
                    }
                })
                .collect::<Vec<_>>()
                .join(","),
            _ if self.read(v, |d| matches!(d, Data::Error)) => {
                let msg = self.get(v, self.str("message")).unwrap_or(V::U);
                format!("Error: {}", self.string(msg))
            }
            _ => "[object Object]".into(),
        }
    }
    pub fn error(&self, message: &str) -> V {
        let error = self.alloc(Data::Error);
        self.define(error, self.str("message"), self.str(message));
        error
    }
    pub fn builtin(&self, name: &'static str, receiver: V, args: &[V]) -> R {
        let a = arg(args, 0);
        let b = arg(args, 1);
        match name {
            "Error" | "RangeError" | "TypeError" | "AggregateError" => {
                let message = if name == "AggregateError" { b } else { a };
                let o = self.error(&self.string(message));
                self.define(o, self.str("name"), self.str(name));
                if name == "AggregateError" {
                    self.define(o, self.str("errors"), a);
                }
                Ok(o)
            }
            "Number" => Ok(V::num(if args.is_empty() { 0. } else { self.num(a) })),
            "Boolean" => Ok(V::bool(self.truth(a))),
            "String" => Ok(if a.is_str() {
                a
            } else {
                self.str(&self.string(a))
            }),
            "Symbol" => Ok(self.alloc(Data::Symbol)),
            "Number.isFinite" => Ok(V::bool(a.is_num() && a.number().is_finite())),
            "Number.isNaN" => Ok(V::bool(a.is_num() && a.number().is_nan())),
            "Number.isInteger" | "Number.isSafeInteger" => Ok(V::bool(
                a.is_num()
                    && a.number().fract() == 0.
                    && (name == "Number.isInteger" || a.number().abs() < 9007199254740992.),
            )),
            "Math.min" | "Math.max" => {
                let min = name == "Math.min";
                let mut result = if min {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                };
                for &v in args {
                    let x = self.num(v);
                    if x.is_nan() {
                        return Ok(V::num(x));
                    }
                    if (if min { x < result } else { x > result })
                        || x == 0. && result == 0. && x.is_sign_negative() == min
                    {
                        result = x;
                    }
                }
                Ok(V::num(result))
            }
            "Math.fround" => Ok(V::num(self.num(a) as f32 as f64)),
            "Math.imul" => Ok(V::num(self.int(a).wrapping_mul(self.int(b)) as f64)),
            "Math.pow" => Ok(V::num(self.num(a).powf(self.num(b)))),
            "Object.entries" => Ok(self.array(
                self.entries(a)?
                    .into_iter()
                    .map(|(k, v)| self.array(vec![k, v]))
                    .collect(),
            )),
            "Object.keys" => self.keys(a),
            "Object.values" => {
                Ok(self.array(self.entries(a)?.into_iter().map(|(_, v)| v).collect()))
            }
            "Object.hasOwn" => Ok(V::bool(self.has_own(a, b))),
            "Object.is" => Ok(V::bool(a == b)),
            "Object.freeze" => Ok(self.freeze(a)),
            "Object.fromEntries" => {
                let target = self.object(&[]);
                let mut cursor = self.local_iter(a)?;
                while let Some(key_value) = self.local_next(&mut cursor)? {
                    let key = self.get(key_value, V::num(0.))?;
                    self.define(target, key, self.get(key_value, V::num(1.))?);
                }
                Ok(target)
            }
            "Object.create" => Ok(self.from_prototype(a)),
            "Object.defineProperty" => {
                let value = self.get(arg(args, 2), self.str("value"))?;
                self.define(a, b, value);
                Ok(a)
            }
            "Object.assign" => {
                for &source in &args[1..] {
                    self.assign(a, source)?;
                }
                Ok(a)
            }
            "Array" | "Map" | "Set" | "WeakMap" | "WeakSet" => self.collection_new(name, args),
            "Array.isArray" | "Array.from" => self.collection_call(receiver, name, args),
            "encodeURIComponent" => Ok(self.encode_uri_component(a)),
            "JSON.stringify" => self.json_stringify(a),
            "JSON.parse" => self.json_parse(a),
            "bind" => Ok(self.alloc(Data::Bound(receiver, a))),
            "call" => self.call(receiver, a, args.get(1..).unwrap_or_default()),
            "exec" | "test" => self.regexp_call(receiver, name, args),
            _ if receiver.is_str() => self.string_call(receiver, name, args),
            _ if !self.collection_name(receiver).is_empty() => {
                self.collection_call(receiver, name, args)
            }
            _ => Err(self.error(&format!("Unexpected builtin {name}"))),
        }
    }
}
