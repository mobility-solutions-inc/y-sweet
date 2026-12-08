// Vendored from yrs-kvstore 0.3.0 (https://github.com/y-crdt/yrs-persistence), MIT License,
// Copyright (c) Bartosz Sypytkowski. See the license notice in `kvstore/mod.rs`.
//
// The key layout is part of the persisted `data.ysweet` format: every byte produced here must
// stay identical to yrs-kvstore 0.3.0, or existing documents will no longer load.

/// Prefix byte used for all of the yrs-kvstore entries.
pub const V1: u8 = 0;

/*
   00{doc_name:n}0      - OID key pattern
   01{oid:4}0           - document key pattern
   01{oid:4}1           - state vector key pattern
   01{oid:4}2{clock:4}0 - document update key pattern
   01{oid:4}3{name:m}0  - document meta key pattern

  First 0 byte is marker for current version of records stored.
  Second 0|1 byte is used to differentiate oid index and document key spaces.
*/

/// Prefix byte used for document name -> OID mapping index key space.
pub const KEYSPACE_OID: u8 = 0;

/// Prefix byte used for document key space.
pub const KEYSPACE_DOC: u8 = 1;

/// Tag byte within [KEYSPACE_DOC] used to identify document's state entry.
pub const SUB_DOC: u8 = 0;

/// Tag byte within [KEYSPACE_DOC] used to identify document's state vector entry.
pub const SUB_STATE_VEC: u8 = 1;

/// Tag byte within [KEYSPACE_DOC] used to identify document's update entries.
pub const SUB_UPDATE: u8 = 2;

/// Tag byte within [KEYSPACE_DOC] used to identify document's metadata entries.
pub const SUB_META: u8 = 3;

pub const TERMINATOR: u8 = 0;
pub const TERMINATOR_HI_WATERMARK: u8 = 255;

#[allow(clippy::upper_case_acronyms)]
pub type OID = u32;

/// A key in the store. yrs-kvstore used a `SmallVec`; the bytes are the same.
pub type Key = Vec<u8>;

fn doc_key_prefix(oid: OID, capacity: usize) -> Key {
    let mut v = Vec::with_capacity(capacity);
    v.push(V1);
    v.push(KEYSPACE_DOC);
    v.extend_from_slice(&oid.to_be_bytes());
    v
}

pub fn key_oid(doc_name: &[u8]) -> Key {
    let mut v = Vec::with_capacity(doc_name.len() + 3);
    v.push(V1);
    v.push(KEYSPACE_OID);
    v.extend_from_slice(doc_name);
    v.push(TERMINATOR);
    v
}

pub fn key_doc(oid: OID) -> Key {
    let mut v = doc_key_prefix(oid, 7);
    v.push(SUB_DOC);
    v
}

pub fn key_doc_start(oid: OID) -> Key {
    key_doc(oid)
}

pub fn key_doc_end(oid: OID) -> Key {
    let mut v = doc_key_prefix(oid, 7);
    v.push(TERMINATOR_HI_WATERMARK);
    v
}

pub fn key_state_vector(oid: OID) -> Key {
    let mut v = doc_key_prefix(oid, 7);
    v.push(SUB_STATE_VEC);
    v
}

pub fn key_update(oid: OID, clock: u32) -> Key {
    let mut v = doc_key_prefix(oid, 12);
    v.push(SUB_UPDATE);
    v.extend_from_slice(&clock.to_be_bytes());
    v.push(TERMINATOR);
    v
}

pub fn doc_meta_name(key: &[u8]) -> &[u8] {
    &key[7..(key.len() - 1)]
}

pub fn doc_oid_name(key: &[u8]) -> &[u8] {
    &key[2..(key.len() - 1)]
}

pub fn key_meta(oid: OID, name: &[u8]) -> Key {
    let mut v = doc_key_prefix(oid, name.len() + 8);
    v.push(SUB_META);
    v.extend_from_slice(name);
    v.push(TERMINATOR);
    v
}

pub fn key_meta_start(oid: OID) -> Key {
    let mut v = doc_key_prefix(oid, 8);
    v.push(SUB_META);
    v.push(TERMINATOR);
    v
}

pub fn key_meta_end(oid: OID) -> Key {
    let mut v = doc_key_prefix(oid, 7);
    v.push(SUB_META + 1);
    v
}

#[cfg(test)]
mod test {
    use super::*;

    /// Byte layouts produced by yrs-kvstore 0.3.0.
    #[test]
    fn key_layout() {
        assert_eq!(key_oid(b"doc"), b"\x00\x00doc\x00");
        assert_eq!(key_doc(0x01020304), [0, 1, 1, 2, 3, 4, 0]);
        assert_eq!(key_doc_end(1), [0, 1, 0, 0, 0, 1, 255]);
        assert_eq!(key_state_vector(1), [0, 1, 0, 0, 0, 1, 1]);
        assert_eq!(
            key_update(1, 0x0a0b0c0d),
            [0, 1, 0, 0, 0, 1, 2, 10, 11, 12, 13, 0]
        );
        assert_eq!(key_meta(1, b"m"), [0, 1, 0, 0, 0, 1, 3, b'm', 0]);
        assert_eq!(key_meta_start(1), [0, 1, 0, 0, 0, 1, 3, 0]);
        assert_eq!(key_meta_end(1), [0, 1, 0, 0, 0, 1, 4]);
        assert_eq!(doc_oid_name(&key_oid(b"doc")), b"doc");
        assert_eq!(doc_meta_name(&key_meta(1, b"meta")), b"meta");
    }
}
