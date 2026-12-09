//! Bencode encoder and decoder
//!
//! Provides structures and functions for decoding and encoding data in the
//! Bencode format, which is the standard serialization format used by BitTorrent.

use crate::error::{BencodeError, BitTorrentError};
use crate::utils::bencode_tokenizer::{BencodeToken, BencodeTokenizer};
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec::Vec;

/// Represents a node in a parsed Bencode structure.
#[derive(Debug, Clone, PartialEq)]
pub enum BNode<'a> {
    Dictionary(Vec<(&'a [u8], BNode<'a>)>),
    List(Vec<BNode<'a>>),
    Number(&'a [u8]),
    String(&'a [u8]),
}

impl<'a> BNode<'a> {
    /// Attempts to retrieve a value from a dictionary node using the specified byte slice key.
    /// Returns `None` if the node is not a dictionary or if the key does not exist.
    pub fn dict_get(&self, key: &[u8]) -> Option<&BNode<'a>> {
        match self {
            BNode::Dictionary(entries) => entries.iter().find(|(k, _)| *k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Returns the byte slice representation if the node is a `BNode::String`.
    pub fn as_string(&self) -> Option<&[u8]> {
        match self {
            BNode::String(bytes) => Some(*bytes),
            _ => None,
        }
    }

    /// Returns the raw byte representation if the node is a `BNode::Number`.
    pub fn as_number_bytes(&self) -> Option<&[u8]> {
        match self {
            BNode::Number(bytes) => Some(*bytes),
            _ => None,
        }
    }

    /// Retrieves a dictionary integer entry and parses it as `T`.
    pub fn dict_get_int<T: core::str::FromStr>(&self, key: &[u8]) -> Option<T> {
        self.dict_get(key)
            .and_then(|n| n.as_number_bytes())
            .and_then(|b| core::str::from_utf8(b).ok())
            .and_then(|s| s.parse::<T>().ok())
    }

    /// Retrieves a dictionary string entry as a UTF-8 `&str`.
    pub fn dict_get_str(&self, key: &[u8]) -> Option<&str> {
        self.dict_get(key)
            .and_then(|n| n.as_string())
            .and_then(|b| core::str::from_utf8(b).ok())
    }
}

/// Helper struct providing entry points for decoding and encoding Bencode data.
pub struct Bencode;

impl Bencode {
    /// Decodes a Bencode byte slice into a `BNode`.
    /// Returns an error if the input contains invalid Bencode or trailing bytes.
    pub fn decode(buffer: &[u8]) -> Result<BNode<'_>, BitTorrentError> {
        let mut parser = Parser {
            tokenizer: BencodeTokenizer::new(buffer),
            depth: 0,
        };
        let node = parser.decode_bnode()?;
        if parser.tokenizer.position() != buffer.len() {
            return Err(BitTorrentError::Bencode(BencodeError::TrailingBytes));
        }
        Ok(node)
    }

    /// Decodes a Bencode byte slice and returns the BNode alongside the number of bytes consumed.
    /// This is useful when raw payload bytes follow the Bencode message.
    pub fn decode_partial(buffer: &[u8]) -> Result<(BNode<'_>, usize), BitTorrentError> {
        let mut parser = Parser {
            tokenizer: BencodeTokenizer::new(buffer),
            depth: 0,
        };
        let node = parser.decode_bnode()?;
        Ok((node, parser.tokenizer.position()))
    }

    /// Encodes a `BNode` structure into a Bencode-compliant byte vector.
    pub fn encode(bnode: &BNode<'_>) -> Vec<u8> {
        let mut output = Vec::new();
        encode_node(bnode, &mut output);
        output
    }

    /// Recursively searches the `bnode` dictionary and nested dictionaries for a matching key.
    pub fn get_dictionary_entry<'a, 'b>(bnode: &'b BNode<'a>, key: &[u8]) -> Option<&'b BNode<'a>> {
        match bnode {
            BNode::Dictionary(entries) => {
                for (entry_key, entry_value) in entries {
                    if *entry_key == key {
                        return Some(entry_value);
                    }
                }
                for (_, entry_value) in entries {
                    if let BNode::Dictionary(_) = entry_value {
                        if let Some(found) = Bencode::get_dictionary_entry(entry_value, key) {
                            return Some(found);
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    /// Recursively retrieves a dictionary entry by key and formats its value as a UTF-8 string.
    pub fn get_dictionary_entry_string(bnode: &BNode<'_>, key: &str) -> Option<String> {
        Bencode::get_dictionary_entry(bnode, key.as_bytes()).and_then(|node| {
            if let Some(bytes) = node.as_string() {
                return Some(String::from_utf8_lossy(bytes).to_string());
            }
            if let Some(bytes) = node.as_number_bytes() {
                return Some(String::from_utf8_lossy(bytes).to_string());
            }
            None
        })
    }
}

const MAX_DEPTH: usize = 50;

/// A Bencode parser state tracker backed by [`BencodeTokenizer`].
struct Parser<'a> {
    tokenizer: BencodeTokenizer<'a>,
    depth: usize,
}

impl<'a> Parser<'a> {
    /// Decodes the next `BNode` from the token stream.
    fn decode_bnode(&mut self) -> Result<BNode<'a>, BitTorrentError> {
        let tok = self
            .tokenizer
            .next_token()
            .ok_or_else(|| BitTorrentError::Bencode(BencodeError::UnexpectedEnd))??;
        self.decode_token(tok)
    }

    /// Decodes a `BNode` given an already-consumed leading token.
    fn decode_token(&mut self, token: BencodeToken<'a>) -> Result<BNode<'a>, BitTorrentError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(BitTorrentError::Bencode(BencodeError::NestingDepthExceeded));
        }
        let node = match token {
            BencodeToken::DictStart => self.decode_dictionary(),
            BencodeToken::ListStart => self.decode_list(),
            BencodeToken::Integer(bytes) => Ok(BNode::Number(bytes)),
            BencodeToken::String(bytes) => Ok(BNode::String(bytes)),
            BencodeToken::End => Err(BitTorrentError::Bencode(BencodeError::InvalidByte(b'e'))),
        };
        self.depth -= 1;
        node
    }

    /// Decodes a Bencode dictionary (starts with 'd', ends with 'e').
    fn decode_dictionary(&mut self) -> Result<BNode<'a>, BitTorrentError> {
        let mut dict = Vec::new();
        loop {
            let key_tok = self
                .tokenizer
                .next_token()
                .ok_or_else(|| BitTorrentError::Bencode(BencodeError::UnexpectedEnd))??;
            match key_tok {
                BencodeToken::End => break,
                BencodeToken::String(key) => {
                    let value = self.decode_bnode()?;
                    dict.push((key, value));
                }
                _ => {
                    return Err(BitTorrentError::Bencode(BencodeError::InvalidStringLength));
                }
            }
        }
        Ok(BNode::Dictionary(dict))
    }

    /// Decodes a Bencode list (starts with 'l', ends with 'e').
    fn decode_list(&mut self) -> Result<BNode<'a>, BitTorrentError> {
        let mut list = Vec::new();
        loop {
            let tok = self
                .tokenizer
                .next_token()
                .ok_or_else(|| BitTorrentError::Bencode(BencodeError::UnexpectedEnd))??;
            if tok == BencodeToken::End {
                break;
            }
            list.push(self.decode_token(tok)?);
        }
        Ok(BNode::List(list))
    }
}

/// Appends a bencoded byte string (`<len>:<bytes>`) into `out`.
pub fn push_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(bytes.len().to_string().as_bytes());
    out.push(b':');
    out.extend_from_slice(bytes);
}

/// Appends a bencoded UTF-8 string into `out`.
pub fn push_str(s: &str, out: &mut Vec<u8>) {
    push_bytes(s.as_bytes(), out);
}

/// Encodes a signed 64-bit integer into bencode (`i<val>e`).
pub fn encode_int(val: i64) -> Vec<u8> {
    alloc::format!("i{}e", val).into_bytes()
}

/// Encodes a byte slice into a bencoded string (`<len>:<bytes>`).
pub fn encode_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 12);
    push_bytes(bytes, &mut out);
    out
}

/// Encodes a UTF-8 string into a bencoded string.
pub fn encode_str(s: &str) -> Vec<u8> {
    encode_bytes(s.as_bytes())
}

/// Encodes a slice of pre-encoded bencode items into a bencode list (`l...e`).
pub fn encode_list(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'l');
    for item in items {
        out.extend_from_slice(item);
    }
    out.push(b'e');
    out
}

/// Sorts dictionary entries lexicographically by key and encodes them into a bencode dictionary (`d...e`).
pub fn encode_dict(entries: &mut [(&[u8], Vec<u8>)]) -> Vec<u8> {
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut out = Vec::new();
    out.push(b'd');
    for (k, v) in entries.iter() {
        push_bytes(k, &mut out);
        out.extend_from_slice(v);
    }
    out.push(b'e');
    out
}

/// Helper function to serialize a `BNode` recursively into Bencode format.
fn encode_node(node: &BNode<'_>, output: &mut Vec<u8>) {
    match node {
        BNode::Dictionary(dict) => {
            output.push(b'd');
            let mut entries: Vec<&(&[u8], BNode<'_>)> = dict.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            for (key, value) in entries {
                output.extend_from_slice(key.len().to_string().as_bytes());
                output.push(b':');
                output.extend_from_slice(key);
                encode_node(value, output);
            }
            output.push(b'e');
        }
        BNode::List(list) => {
            output.push(b'l');
            for item in list {
                encode_node(item, output);
            }
            output.push(b'e');
        }
        BNode::Number(number) => {
            output.push(b'i');
            output.extend_from_slice(number);
            output.push(b'e');
        }
        BNode::String(value) => {
            output.extend_from_slice(value.len().to_string().as_bytes());
            output.push(b':');
            output.extend_from_slice(value);
        }
    }
}
