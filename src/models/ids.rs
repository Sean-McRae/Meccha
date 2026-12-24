//! Tool-call ids. The harness mints ids in one universal shape (nine
//! letters and digits, which every server's format accepts), and ids from
//! any server are mapped to the target's format when a request is built:
//! deterministically, so the same history serializes the same way on every
//! request (the prompt cache holds), and the stored history never changes.

use super::profile::IdFormat;
use std::borrow::Cow;

const ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn base62(mut n: u64, len: usize) -> String {
    let mut out = vec![b'0'; len];
    for slot in out.iter_mut().rev() {
        *slot = ALPHABET[(n % 62) as usize];
        n /= 62;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// A fresh id: nine letters and digits.
pub fn mint() -> String {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let n = u64::from_le_bytes(bytes[..8].try_into().unwrap_or_default());
    base62(n, 9)
}

fn fnv(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn hashed(id: &str) -> String {
    base62(fnv(id), 9)
}

fn portable(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// `id` as the target accepts it.
pub fn map(id: &str, format: IdFormat) -> Cow<'_, str> {
    let ok = match format {
        IdFormat::Any => true,
        IdFormat::Portable => portable(id),
        IdFormat::Max40 => !id.is_empty() && id.chars().count() <= 40,
        IdFormat::Alnum9 => id.len() == 9 && id.chars().all(|c| c.is_ascii_alphanumeric()),
    };
    if ok {
        Cow::Borrowed(id)
    } else {
        Cow::Owned(hashed(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn minted_ids_fit_every_format() {
        for _ in 0..200 {
            let id = mint();
            for format in [IdFormat::Any, IdFormat::Portable, IdFormat::Max40, IdFormat::Alnum9] {
                assert_eq!(map(&id, format), id.as_str());
            }
        }
    }

    #[test]
    fn mixed_provider_history_maps_without_collisions_and_stably() {
        let ids: Vec<String> = (0..5000)
            .flat_map(|i| [format!("toolu_01{i:022}"), format!("call_{i}"), format!("chatcmpl-tool-{i:032x}"), format!("toolu_text_{i}")])
            .collect();
        let mapped: HashSet<String> = ids.iter().map(|id| map(id, IdFormat::Alnum9).into_owned()).collect();
        assert_eq!(mapped.len(), ids.len(), "no two ids map to the same one");
        assert!(mapped.iter().all(|m| m.len() == 9 && m.chars().all(|c| c.is_ascii_alphanumeric())));
        assert_eq!(map("call_7", IdFormat::Alnum9), map("call_7", IdFormat::Alnum9));
        assert_eq!(map("call_7", IdFormat::Portable), "call_7");
        assert_eq!(map(&"x".repeat(64), IdFormat::Max40).len(), 9);
        assert_eq!(map("chatcmpl-tool-0123456789abcdef0123456789abcdef", IdFormat::Portable).len(), 9);
    }
}
