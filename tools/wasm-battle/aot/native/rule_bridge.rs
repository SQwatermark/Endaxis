//! 输入在这里解包。数值和路径匹配在 Rust 中完成，不创建 JS 风格的谓词对象。
use super::{
    generated::keys,
    rules::{self, Compare, Match},
    Heap, R, V,
};

pub fn compare(h: &Heap, left: V, right: V, operator: V, precision: V) -> R {
    let op = match operator {
        keys::EQUAL => Compare::Equal,
        keys::NOT_EQUAL => Compare::NotEqual,
        keys::GREATER => Compare::Greater,
        keys::GREATER_OR_EQUAL => Compare::GreaterOrEqual,
        keys::LESS => Compare::Less,
        keys::LESS_OR_EQUAL => Compare::LessOrEqual,
        _ => return Ok(V::U),
    };
    let compare = if matches!(precision, V::U | keys::FLOAT) {
        rules::compare
    } else {
        rules::compare_double
    };
    Ok(V::bool(compare(h.num(left), op, h.num(right))))
}

fn matches_path(h: &Heap, owned: V, required: V, exact: bool) -> bool {
    owned == required
        || (!exact
            && owned.is_str()
            && required.is_str()
            && h.text(owned)
                .strip_prefix(h.text(required).as_ref())
                .is_some_and(|tail| tail.starts_with('/')))
}

pub fn matches_tag(h: &Heap, owned: V, required: V, exact_path: V) -> R {
    Ok(V::bool(matches_path(
        h,
        owned,
        required,
        h.truth(exact_path),
    )))
}

pub fn query_tags(h: &Heap, owned: V, required: V, mode: V, exact_path: V) -> R {
    if mode == keys::EXACT {
        let mut actual = std::collections::HashSet::new();
        let mut iter = h.local_iter(owned)?;
        while let Some(tag) = h.local_next(&mut iter)? {
            actual.insert(tag);
        }
        let expected: std::collections::HashSet<_> = h.items(required)?.into_iter().collect();
        return Ok(V::bool(actual == expected));
    }
    let mode = match mode {
        keys::HAS_ANY => Match::HasAny,
        keys::HAS_ALL => Match::HasAll,
        keys::EXCEPT_ANY => Match::ExceptAny,
        keys::EXCEPT_ALL => Match::ExceptAll,
        _ => return Ok(V::U),
    };
    let exact = h.truth(exact_path);
    let count = h.collection_len(required);
    let tags = (0..count)
        .filter(|&i| h.array_has(required, i))
        .map(|i| h.array_get(required, i));
    // 单项条件应在第一次命中时停下，保留一次性迭代器的未读部分。
    if count == 1 && h.array_has(required, 0) {
        let tag = h.array_get(required, 0);
        let mut iter = h.local_iter(owned)?;
        let mut found = false;
        while let Some(candidate) = h.local_next(&mut iter)? {
            if matches_path(h, candidate, tag, exact) {
                found = true;
                break;
            }
        }
        return Ok(V::bool(rules::matches(std::iter::once(tag), mode, |_| {
            found
        })));
    }
    if h.collection_name(owned) == "Array" || count == 0 {
        return Ok(V::bool(rules::matches(tags, mode, |tag| {
            (0..h.collection_len(owned)).any(|i| matches_path(h, h.array_get(owned, i), tag, exact))
        })));
    }
    let all = h.items(owned)?;
    Ok(V::bool(rules::matches(tags, mode, |tag| {
        all.iter()
            .any(|&candidate| matches_path(h, candidate, tag, exact))
    })))
}
