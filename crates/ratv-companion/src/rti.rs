//! Apple Remote Text Input (RTI) `NSKeyedArchiver` / `RTIKeyedArchiver` codec
//! used by Companion Link keyboard sessions (`_tiStart`, `_tiStarted`, `_tiStopped`, `_tiC`).
//!
//! Parses `_tiD` binary plist archives into structured [`TextInputSession`] and
//! [`TextInputTraits`] values (including `TITextInputTraits` bitfield flags,
//! `RTIDocumentTraits`, and `RTIDocumentState`), and encodes `RTITextOperations`
//! and `TIKeyboardOutput` binary plists for text insertion, backward deletion,
//! clearing, and submission.

use std::io::Cursor;

use plist::{Dictionary, Uid, Value as PlistValue};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const MAX_RESOLVE_DEPTH: usize = 32;

// Bitfield positions in Apple's `TITextInputTraits.flags` (verified against
// macOS/tvOS TextInput.framework NSCoder encoding).
const TI_TRAITS_KEYBOARD_TYPE_SHIFT: u64 = 6;
const TI_TRAITS_KEYBOARD_TYPE_MASK: u64 = 0x1F;
const TI_TRAITS_RETURN_KEY_TYPE_SHIFT: u64 = 14;
const TI_TRAITS_RETURN_KEY_TYPE_MASK: u64 = 0x1F;
const TI_TRAITS_SECURE_TEXT_ENTRY_BIT: u64 = 1 << 24;

/// UIKit / TVUIKit `UIKeyboardType` value reported by `TITextInputTraits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyboardType {
    /// Default keyboard (`0`).
    #[default]
    Default,
    /// ASCII-capable keyboard (`1`).
    AsciiCapable,
    /// Numbers and punctuation keyboard (`2`).
    NumbersAndPunctuation,
    /// URL entry keyboard (`3`).
    Url,
    /// Numeric keypad (`4`).
    NumberPad,
    /// Telephone keypad (`5`).
    PhonePad,
    /// Name or phone number entry keyboard (`6`).
    NamePhonePad,
    /// Email address entry keyboard (`7`).
    EmailAddress,
    /// Decimal keypad (`8`).
    DecimalPad,
    /// Twitter / social handle keyboard (`9`).
    Twitter,
    /// Web search keyboard (`10`).
    WebSearch,
    /// ASCII-capable numeric keypad (`11`).
    AsciiCapableNumberPad,
    /// Unrecognized raw `UIKeyboardType` code.
    Unknown(u64),
}

impl KeyboardType {
    /// Decode a raw `UIKeyboardType` integer.
    pub fn from_raw(value: u64) -> Self {
        match value {
            0 => Self::Default,
            1 => Self::AsciiCapable,
            2 => Self::NumbersAndPunctuation,
            3 => Self::Url,
            4 => Self::NumberPad,
            5 => Self::PhonePad,
            6 => Self::NamePhonePad,
            7 => Self::EmailAddress,
            8 => Self::DecimalPad,
            9 => Self::Twitter,
            10 => Self::WebSearch,
            11 => Self::AsciiCapableNumberPad,
            other => Self::Unknown(other),
        }
    }

    /// Return the raw `UIKeyboardType` integer.
    pub fn raw(self) -> u64 {
        match self {
            Self::Default => 0,
            Self::AsciiCapable => 1,
            Self::NumbersAndPunctuation => 2,
            Self::Url => 3,
            Self::NumberPad => 4,
            Self::PhonePad => 5,
            Self::NamePhonePad => 6,
            Self::EmailAddress => 7,
            Self::DecimalPad => 8,
            Self::Twitter => 9,
            Self::WebSearch => 10,
            Self::AsciiCapableNumberPad => 11,
            Self::Unknown(v) => v,
        }
    }
}

/// UIKit / TVUIKit `UIReturnKeyType` value reported by `TITextInputTraits`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReturnKeyType {
    /// Default return key (`0`).
    #[default]
    Default,
    /// "Go" action (`1`).
    Go,
    /// "Google" search action (`2`).
    Google,
    /// "Join" action (`3`).
    Join,
    /// "Next" field action (`4`).
    Next,
    /// "Route" action (`5`).
    Route,
    /// "Search" action (`6`).
    Search,
    /// "Send" action (`7`).
    Send,
    /// "Yahoo" search action (`8`).
    Yahoo,
    /// "Done" action (`9`).
    Done,
    /// "Emergency Call" action (`10`).
    EmergencyCall,
    /// "Continue" action (`11`).
    Continue,
    /// Unrecognized raw `UIReturnKeyType` code.
    Unknown(u64),
}

impl ReturnKeyType {
    /// Decode a raw `UIReturnKeyType` integer.
    pub fn from_raw(value: u64) -> Self {
        match value {
            0 => Self::Default,
            1 => Self::Go,
            2 => Self::Google,
            3 => Self::Join,
            4 => Self::Next,
            5 => Self::Route,
            6 => Self::Search,
            7 => Self::Send,
            8 => Self::Yahoo,
            9 => Self::Done,
            10 => Self::EmergencyCall,
            11 => Self::Continue,
            other => Self::Unknown(other),
        }
    }

    /// Return the raw `UIReturnKeyType` integer.
    pub fn raw(self) -> u64 {
        match self {
            Self::Default => 0,
            Self::Go => 1,
            Self::Google => 2,
            Self::Join => 3,
            Self::Next => 4,
            Self::Route => 5,
            Self::Search => 6,
            Self::Send => 7,
            Self::Yahoo => 8,
            Self::Done => 9,
            Self::EmergencyCall => 10,
            Self::Continue => 11,
            Self::Unknown(v) => v,
        }
    }
}

/// Input field metadata decoded from `RTIDocumentTraits` and `TITextInputTraits`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextInputTraits {
    /// Whether the field is masked (password or PIN entry).
    pub is_secure: bool,
    /// Requested keyboard layout (`UIKeyboardType`).
    pub keyboard_type: Option<KeyboardType>,
    /// Requested return/submit key label (`UIReturnKeyType`).
    pub return_key_type: Option<ReturnKeyType>,
    /// Autofill semantic content type (`UITextContentType`, e.g. `"email-address"`).
    pub text_content_type: Option<String>,
    /// Dialog or field title.
    pub title: Option<String>,
    /// Prompt or placeholder instructions displayed to the user.
    pub prompt: Option<String>,
    /// Bundle identifier of the focused tvOS app.
    pub bundle_id: Option<String>,
    /// Localized name of the focused tvOS app.
    pub app_name: Option<String>,
    /// Associated web domains for password autofill (`assdDmns`).
    pub associated_domains: Vec<String>,
}

/// Active Apple TV Remote Text Input session decoded from Companion `_tiD`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextInputSession {
    /// 16-byte RTI session UUID required for outbound `_tiC` text operations.
    pub session_uuid: Vec<u8>,
    /// Current text content of the focused field (`contextBeforeInput` +
    /// `selectedText` + `contextAfterInput`).
    pub text: String,
    /// Keyboard, autofill, security, and app metadata for the focused field.
    pub traits: TextInputTraits,
}

/// Parsed partial or full RTI payload from `_tiStart`, `_tiStarted`, or `_tiC`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtiPayload {
    /// 16-byte RTI session UUID, when present in the archive.
    pub session_uuid: Option<Vec<u8>>,
    /// Decoded text buffer, when `documentState` is present.
    pub text: Option<String>,
    /// Decoded field metadata, when `documentTraits` is present.
    pub traits: Option<TextInputTraits>,
}

impl RtiPayload {
    /// Convert into a full [`TextInputSession`] when `session_uuid` is present.
    pub fn into_session(self) -> Result<TextInputSession> {
        let session_uuid = self
            .session_uuid
            .ok_or_else(|| Error::Rti("RTI archive missing sessionUUID".into()))?;
        Ok(TextInputSession {
            session_uuid,
            text: self.text.unwrap_or_default(),
            traits: self.traits.unwrap_or_default(),
        })
    }

    /// Merge this payload into an existing session (preserving previously known
    /// `traits` or `text` when an incremental `_tiC` update omits them).
    pub fn merge_into(&self, existing: Option<&TextInputSession>) -> Option<TextInputSession> {
        let session_uuid = self
            .session_uuid
            .clone()
            .or_else(|| existing.map(|s| s.session_uuid.clone()))?;
        let same_session = existing.is_some_and(|s| s.session_uuid == session_uuid);
        let text = self.text.clone().unwrap_or_else(|| {
            if same_session {
                existing.map(|s| s.text.clone()).unwrap_or_default()
            } else {
                String::new()
            }
        });
        let traits = self.traits.clone().unwrap_or_else(|| {
            if same_session {
                existing.map(|s| s.traits.clone()).unwrap_or_default()
            } else {
                TextInputTraits::default()
            }
        });
        Some(TextInputSession {
            session_uuid,
            text,
            traits,
        })
    }
}

// ---------------------------------------------------------------------------
// General-purpose NSKeyedArchiver binary plist reader
// ---------------------------------------------------------------------------

/// Lightweight reader for Apple `NSKeyedArchiver` / `RTIKeyedArchiver` binary plists.
#[derive(Debug, Clone)]
pub struct KeyedArchive {
    top: Dictionary,
    objects: Vec<PlistValue>,
}

impl KeyedArchive {
    /// Parse a binary (or XML) `NSKeyedArchiver` plist buffer.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let root: PlistValue = plist::from_reader(Cursor::new(bytes))?;
        let dict = root
            .into_dictionary()
            .ok_or_else(|| Error::Rti("NSKeyedArchiver root is not a dictionary".into()))?;
        let top = dict
            .get("$top")
            .and_then(PlistValue::as_dictionary)
            .cloned()
            .ok_or_else(|| Error::Rti("NSKeyedArchiver missing `$top` dictionary".into()))?;
        let objects = dict
            .get("$objects")
            .and_then(PlistValue::as_array)
            .cloned()
            .ok_or_else(|| Error::Rti("NSKeyedArchiver missing `$objects` array".into()))?;
        Ok(Self { top, objects })
    }

    /// Resolve a plist value by following `Uid` references into `$objects`.
    /// Returns `None` for out-of-bounds UIDs, cycles, or the `"$null"` sentinel.
    pub fn resolve<'a>(&'a self, mut value: &'a PlistValue) -> Option<&'a PlistValue> {
        for _ in 0..MAX_RESOLVE_DEPTH {
            match value {
                PlistValue::Uid(uid) => {
                    let idx = usize::try_from(uid.get()).ok()?;
                    value = self.objects.get(idx)?;
                }
                PlistValue::String(s) if s == "$null" => return None,
                other => return Some(other),
            }
        }
        None
    }

    /// Look up a top-level entry in `$top` and resolve its UID reference.
    pub fn top(&self, key: &str) -> Option<&PlistValue> {
        self.top.get(key).and_then(|v| self.resolve(v))
    }

    /// Look up a key inside a resolved dictionary and resolve its UID reference.
    pub fn get<'a>(&'a self, container: &'a PlistValue, key: &str) -> Option<&'a PlistValue> {
        let dict = self.resolve(container)?.as_dictionary()?;
        dict.get(key).and_then(|v| self.resolve(v))
    }

    /// Traverse a sequence of dictionary keys starting from `$top`.
    pub fn get_path(&self, path: &[&str]) -> Option<&PlistValue> {
        let (&first, rest) = path.split_first()?;
        let mut cur = self.top(first)?;
        for &key in rest {
            cur = self.get(cur, key)?;
        }
        Some(cur)
    }

    /// Extract a resolved `String` value.
    pub fn as_string(&self, value: &PlistValue) -> Option<String> {
        let resolved = self.resolve(value)?;
        if let Some(s) = resolved.as_string() {
            return Some(s.to_string());
        }
        // `NSMutableString` / archived string wrapper using `NS.string`
        resolved
            .as_dictionary()
            .and_then(|d| d.get("NS.string"))
            .and_then(|v| self.resolve(v))
            .and_then(PlistValue::as_string)
            .map(str::to_string)
    }

    /// Extract a resolved byte slice (`Data` or `NSData` wrapper).
    pub fn as_bytes(&self, value: &PlistValue) -> Option<Vec<u8>> {
        let resolved = self.resolve(value)?;
        if let Some(b) = resolved.as_data() {
            return Some(b.to_vec());
        }
        resolved
            .as_dictionary()
            .and_then(|d| d.get("NS.data"))
            .and_then(|v| self.resolve(v))
            .and_then(PlistValue::as_data)
            .map(<[u8]>::to_vec)
    }

    /// Extract raw 16-byte UUID bytes from either direct `Data` or an archived `NSUUID`.
    pub fn as_uuid_bytes(&self, value: &PlistValue) -> Option<Vec<u8>> {
        let resolved = self.resolve(value)?;
        if let Some(b) = resolved.as_data()
            && b.len() == 16
        {
            return Some(b.to_vec());
        }
        let b = resolved
            .as_dictionary()
            .and_then(|d| d.get("NS.uuidbytes"))
            .and_then(|v| self.resolve(v))
            .and_then(PlistValue::as_data)?;
        if b.len() == 16 {
            Some(b.to_vec())
        } else {
            None
        }
    }

    /// Extract an unsigned integer from a resolved `Integer` value.
    pub fn as_u64(&self, value: &PlistValue) -> Option<u64> {
        let resolved = self.resolve(value)?;
        resolved.as_unsigned_integer().or_else(|| {
            resolved
                .as_signed_integer()
                .and_then(|i| u64::try_from(i).ok())
        })
    }

    /// Extract a signed integer from a resolved `Integer` value.
    pub fn as_i64(&self, value: &PlistValue) -> Option<i64> {
        let resolved = self.resolve(value)?;
        resolved.as_signed_integer().or_else(|| {
            resolved
                .as_unsigned_integer()
                .and_then(|u| i64::try_from(u).ok())
        })
    }

    /// Extract a finite floating-point number from a resolved `Real` or `Integer` value.
    pub fn as_f64(&self, value: &PlistValue) -> Option<f64> {
        let resolved = self.resolve(value)?;
        let f = resolved
            .as_real()
            .or_else(|| resolved.as_signed_integer().map(|i| i as f64))
            .or_else(|| resolved.as_unsigned_integer().map(|u| u as f64))?;
        f.is_finite().then_some(f)
    }

    /// Extract a boolean from a resolved `Boolean` or `Integer` (0/1) value.
    pub fn as_bool(&self, value: &PlistValue) -> Option<bool> {
        let resolved = self.resolve(value)?;
        resolved
            .as_boolean()
            .or_else(|| self.as_u64(resolved).map(|v| v != 0))
    }

    /// Extract a list of strings from either a newline-delimited string (as used by
    /// Apple's `RTIDocumentTraits.assdDmns`), a direct `Array`, or an archived `NSArray`.
    pub fn as_string_list(&self, value: &PlistValue) -> Vec<String> {
        let Some(resolved) = self.resolve(value) else {
            return Vec::new();
        };
        if let Some(s) = resolved.as_string() {
            return s
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_string)
                .collect();
        }
        if let Some(arr) = resolved.as_array() {
            return arr.iter().filter_map(|v| self.as_string(v)).collect();
        }
        if let Some(dict) = resolved.as_dictionary()
            && let Some(items) = dict
                .get("NS.objects")
                .and_then(|v| self.resolve(v))
                .and_then(PlistValue::as_array)
        {
            return items.iter().filter_map(|v| self.as_string(v)).collect();
        }
        Vec::new()
    }
}

fn first_non_empty_string(
    archive: &KeyedArchive,
    obj: &PlistValue,
    keys: &[&str],
) -> Option<String> {
    for &key in keys {
        if let Some(val) = archive.get(obj, key)
            && let Some(s) = archive.as_string(val)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

/// Parse an incoming Companion `_tiD` binary plist into a partial or full [`RtiPayload`].
pub fn parse_rti_payload(bytes: &[u8]) -> Result<RtiPayload> {
    let archive = KeyedArchive::from_bytes(bytes)?;

    // `RTIInputSystemDataPayload` stores keys directly in `$top`; also accept
    // archives wrapped in `$top.root` for flexibility.
    let root_obj = archive.top("root");

    let session_uuid = archive
        .top("sessionUUID")
        .or_else(|| root_obj.and_then(|r| archive.get(r, "sessionUUID")))
        .and_then(|v| archive.as_uuid_bytes(v));

    let doc_state_obj = archive
        .top("documentState")
        .or_else(|| root_obj.and_then(|r| archive.get(r, "documentState")));

    let text = doc_state_obj.map(|ds| {
        let ti_doc = archive
            .get(ds, "docSt")
            .or_else(|| archive.get(ds, "documentState"))
            .unwrap_or(ds);
        let mut combined = String::new();
        for key in ["contextBeforeInput", "selectedText", "contextAfterInput"] {
            if let Some(val) = archive.get(ti_doc, key)
                && let Some(part) = archive.as_string(val)
            {
                combined.push_str(&part);
            }
        }
        combined
    });

    let doc_traits_obj = archive
        .top("documentTraits")
        .or_else(|| root_obj.and_then(|r| archive.get(r, "documentTraits")));

    let traits = doc_traits_obj.map(|dt| {
        let mut out = TextInputTraits {
            bundle_id: first_non_empty_string(&archive, dt, &["bId", "bundleId", "aId", "appId"]),
            app_name: first_non_empty_string(
                &archive,
                dt,
                &["locApp", "localizedAppName", "app", "appName"],
            ),
            title: first_non_empty_string(&archive, dt, &["title"]),
            prompt: first_non_empty_string(&archive, dt, &["prompt"]),
            associated_domains: archive
                .get(dt, "assdDmns")
                .or_else(|| archive.get(dt, "associatedDomains"))
                .map(|v| archive.as_string_list(v))
                .unwrap_or_default(),
            ..Default::default()
        };

        if archive
            .get(dt, "pinIdxs")
            .or_else(|| archive.get(dt, "PINEntrySeparatorIndexes"))
            .is_some()
        {
            out.is_secure = true;
        }

        if let Some(ti_traits) = archive
            .get(dt, "tiTraits")
            .or_else(|| archive.get(dt, "textInputTraits"))
        {
            if let Some(flags) = archive
                .get(ti_traits, "flags")
                .and_then(|v| archive.as_u64(v))
            {
                let kt = (flags >> TI_TRAITS_KEYBOARD_TYPE_SHIFT) & TI_TRAITS_KEYBOARD_TYPE_MASK;
                let rk =
                    (flags >> TI_TRAITS_RETURN_KEY_TYPE_SHIFT) & TI_TRAITS_RETURN_KEY_TYPE_MASK;
                out.keyboard_type = Some(KeyboardType::from_raw(kt));
                out.return_key_type = Some(ReturnKeyType::from_raw(rk));
                if (flags & TI_TRAITS_SECURE_TEXT_ENTRY_BIT) != 0 {
                    out.is_secure = true;
                }
            }

            if let Some(sec) = archive
                .get(ti_traits, "secureTextEntry")
                .and_then(|v| archive.as_bool(v))
                && sec
            {
                out.is_secure = true;
            }
            if let Some(kt) = archive
                .get(ti_traits, "keyboardType")
                .and_then(|v| archive.as_u64(v))
            {
                out.keyboard_type = Some(KeyboardType::from_raw(kt));
            }
            if let Some(rk) = archive
                .get(ti_traits, "returnKeyType")
                .and_then(|v| archive.as_u64(v))
            {
                out.return_key_type = Some(ReturnKeyType::from_raw(rk));
            }
            out.text_content_type =
                first_non_empty_string(&archive, ti_traits, &["textContentType"]);
        }

        out
    });

    Ok(RtiPayload {
        session_uuid,
        text,
        traits,
    })
}

/// Parse an incoming Companion `_tiD` binary plist into a [`TextInputSession`].
pub fn parse_text_input_session(bytes: &[u8]) -> Result<TextInputSession> {
    parse_rti_payload(bytes)?.into_session()
}

// ---------------------------------------------------------------------------
// RTIKeyedArchiver encoder for outbound `_tiC` (`RTITextOperations`)
// ---------------------------------------------------------------------------

fn class_descriptor(classname: &str, classes: &[&str]) -> PlistValue {
    let mut dict = Dictionary::new();
    dict.insert(
        "$classname".to_string(),
        PlistValue::String(classname.to_string()),
    );
    dict.insert(
        "$classes".to_string(),
        PlistValue::Array(
            classes
                .iter()
                .map(|c| PlistValue::String((*c).to_string()))
                .collect(),
        ),
    );
    PlistValue::Dictionary(dict)
}

/// Encode an `RTIKeyedArchiver` binary plist containing `RTITextOperations` and
/// `TIKeyboardOutput` for Companion `_tiC`.
pub fn encode_rti_text_operations(
    session_uuid: &[u8],
    insertion_text: Option<&str>,
    deletion_count: Option<u64>,
    text_to_assert: Option<&str>,
) -> Result<Vec<u8>> {
    if session_uuid.len() != 16 {
        return Err(Error::InvalidArgument(format!(
            "RTI targetSessionUUID must be 16 bytes (got {})",
            session_uuid.len()
        )));
    }

    // Reserve indices:
    // 0: "$null"
    // 1: RTITextOperations
    // 2: TIKeyboardOutput
    // 3: TIKeyboardOutput $class
    // 4: NSUUID
    // 5: NSUUID $class
    // 6: RTITextOperations $class
    // 7+: optional strings (insertionText, textToAssert)
    let mut objects: Vec<PlistValue> = Vec::with_capacity(9);
    objects.push(PlistValue::String("$null".to_string()));
    objects.push(PlistValue::Dictionary(Dictionary::new())); // placeholder 1
    objects.push(PlistValue::Dictionary(Dictionary::new())); // placeholder 2
    objects.push(class_descriptor(
        "TIKeyboardOutput",
        &["TIKeyboardOutput", "NSObject"],
    ));

    let mut nsuuid = Dictionary::new();
    nsuuid.insert(
        "NS.uuidbytes".to_string(),
        PlistValue::Data(session_uuid.to_vec()),
    );
    nsuuid.insert("$class".to_string(), PlistValue::Uid(Uid::new(5)));
    objects.push(PlistValue::Dictionary(nsuuid));
    objects.push(class_descriptor("NSUUID", &["NSUUID", "NSObject"]));
    objects.push(class_descriptor(
        "RTITextOperations",
        &["RTITextOperations", "NSObject"],
    ));

    let mut kb_output = Dictionary::new();
    kb_output.insert("$class".to_string(), PlistValue::Uid(Uid::new(3)));
    if let Some(text) = insertion_text {
        let uid = objects.len() as u64;
        objects.push(PlistValue::String(text.to_string()));
        kb_output.insert("insertionText".to_string(), PlistValue::Uid(Uid::new(uid)));
    }
    if let Some(count) = deletion_count
        && count > 0
    {
        kb_output.insert(
            "deletionCount".to_string(),
            PlistValue::Integer(count.into()),
        );
    }
    objects[2] = PlistValue::Dictionary(kb_output);

    let mut text_ops = Dictionary::new();
    text_ops.insert("$class".to_string(), PlistValue::Uid(Uid::new(6)));
    text_ops.insert(
        "targetSessionUUID".to_string(),
        PlistValue::Uid(Uid::new(4)),
    );
    text_ops.insert("keyboardOutput".to_string(), PlistValue::Uid(Uid::new(2)));
    if let Some(assert_text) = text_to_assert {
        let uid = objects.len() as u64;
        objects.push(PlistValue::String(assert_text.to_string()));
        text_ops.insert("textToAssert".to_string(), PlistValue::Uid(Uid::new(uid)));
    }
    objects[1] = PlistValue::Dictionary(text_ops);

    let mut top = Dictionary::new();
    top.insert("textOperations".to_string(), PlistValue::Uid(Uid::new(1)));

    let mut root = Dictionary::new();
    root.insert("$version".to_string(), PlistValue::Integer(100_000.into()));
    root.insert(
        "$archiver".to_string(),
        PlistValue::String("RTIKeyedArchiver".to_string()),
    );
    root.insert("$top".to_string(), PlistValue::Dictionary(top));
    root.insert("$objects".to_string(), PlistValue::Array(objects));

    let mut out = Vec::new();
    PlistValue::Dictionary(root).to_writer_binary(&mut out)?;
    Ok(out)
}

/// Encode an RTI `_tiC` payload that inserts `text` at the current cursor.
pub fn encode_rti_insert(session_uuid: &[u8], text: &str) -> Result<Vec<u8>> {
    encode_rti_text_operations(session_uuid, Some(text), None, None)
}

/// Encode an RTI `_tiC` payload that deletes `count` characters backward.
pub fn encode_rti_delete_backward(session_uuid: &[u8], count: usize) -> Result<Vec<u8>> {
    encode_rti_text_operations(session_uuid, None, Some(count as u64), None)
}

/// Encode an RTI `_tiC` payload that clears the current text field (`textToAssert = ""`).
pub fn encode_rti_clear(session_uuid: &[u8]) -> Result<Vec<u8>> {
    encode_rti_text_operations(session_uuid, None, None, Some(""))
}

/// Encode an RTI `_tiC` payload that submits the current text field (`insertionText = "\n"`).
pub fn encode_rti_submit(session_uuid: &[u8]) -> Result<Vec<u8>> {
    encode_rti_text_operations(session_uuid, Some("\n"), None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_sample_rti_archive(
        uuid: [u8; 16],
        before: &str,
        selected: Option<&str>,
        after: Option<&str>,
        flags: u64,
        content_type: Option<&str>,
        include_pin_idxs: bool,
    ) -> Vec<u8> {
        let mut objects: Vec<PlistValue> = vec![PlistValue::String("$null".to_string())];

        // 1: RTIDocumentState -> docSt = UID(2)
        let mut rti_doc_state = Dictionary::new();
        rti_doc_state.insert("docSt".to_string(), PlistValue::Uid(Uid::new(2)));
        objects.push(PlistValue::Dictionary(rti_doc_state));

        // 2: TIDocumentState (placeholder)
        objects.push(PlistValue::Dictionary(Dictionary::new()));

        let mut ti_doc_state = Dictionary::new();
        let before_uid = objects.len() as u64;
        objects.push(PlistValue::String(before.to_string()));
        ti_doc_state.insert(
            "contextBeforeInput".to_string(),
            PlistValue::Uid(Uid::new(before_uid)),
        );
        if let Some(sel) = selected {
            let uid = objects.len() as u64;
            objects.push(PlistValue::String(sel.to_string()));
            ti_doc_state.insert("selectedText".to_string(), PlistValue::Uid(Uid::new(uid)));
        }
        if let Some(aft) = after {
            let uid = objects.len() as u64;
            objects.push(PlistValue::String(aft.to_string()));
            ti_doc_state.insert(
                "contextAfterInput".to_string(),
                PlistValue::Uid(Uid::new(uid)),
            );
        }
        objects[2] = PlistValue::Dictionary(ti_doc_state);

        // TITextInputTraits
        let mut ti_traits = Dictionary::new();
        ti_traits.insert("flags".to_string(), PlistValue::Integer(flags.into()));
        ti_traits.insert("version".to_string(), PlistValue::Integer(2.into()));
        if let Some(ct) = content_type {
            let uid = objects.len() as u64;
            objects.push(PlistValue::String(ct.to_string()));
            ti_traits.insert(
                "textContentType".to_string(),
                PlistValue::Uid(Uid::new(uid)),
            );
        }
        let ti_traits_uid = objects.len() as u64;
        objects.push(PlistValue::Dictionary(ti_traits));

        // RTIDocumentTraits
        let bid_uid = objects.len() as u64;
        objects.push(PlistValue::String("com.example.StreamApp".to_string()));
        let app_uid = objects.len() as u64;
        objects.push(PlistValue::String("Stream App".to_string()));
        let title_uid = objects.len() as u64;
        objects.push(PlistValue::String("Sign In".to_string()));
        let prompt_uid = objects.len() as u64;
        objects.push(PlistValue::String("Enter your email".to_string()));
        let domains_uid = objects.len() as u64;
        objects.push(PlistValue::String(
            "example.com\nauth.example.com".to_string(),
        ));

        let mut doc_traits = Dictionary::new();
        doc_traits.insert("bId".to_string(), PlistValue::Uid(Uid::new(bid_uid)));
        doc_traits.insert("locApp".to_string(), PlistValue::Uid(Uid::new(app_uid)));
        doc_traits.insert("title".to_string(), PlistValue::Uid(Uid::new(title_uid)));
        doc_traits.insert("prompt".to_string(), PlistValue::Uid(Uid::new(prompt_uid)));
        doc_traits.insert(
            "assdDmns".to_string(),
            PlistValue::Uid(Uid::new(domains_uid)),
        );
        doc_traits.insert(
            "tiTraits".to_string(),
            PlistValue::Uid(Uid::new(ti_traits_uid)),
        );
        if include_pin_idxs {
            let pin_uid = objects.len() as u64;
            let mut pin = Dictionary::new();
            pin.insert("NSLength".to_string(), PlistValue::Integer(1.into()));
            objects.push(PlistValue::Dictionary(pin));
            doc_traits.insert("pinIdxs".to_string(), PlistValue::Uid(Uid::new(pin_uid)));
        }
        let doc_traits_uid = objects.len() as u64;
        objects.push(PlistValue::Dictionary(doc_traits));

        let uuid_uid = objects.len() as u64;
        objects.push(PlistValue::Data(uuid.to_vec()));

        let mut top = Dictionary::new();
        top.insert(
            "sessionUUID".to_string(),
            PlistValue::Uid(Uid::new(uuid_uid)),
        );
        top.insert("documentState".to_string(), PlistValue::Uid(Uid::new(1)));
        top.insert(
            "documentTraits".to_string(),
            PlistValue::Uid(Uid::new(doc_traits_uid)),
        );

        let mut root = Dictionary::new();
        root.insert("$version".to_string(), PlistValue::Integer(100_000.into()));
        root.insert(
            "$archiver".to_string(),
            PlistValue::String("RTIKeyedArchiver".to_string()),
        );
        root.insert("$top".to_string(), PlistValue::Dictionary(top));
        root.insert("$objects".to_string(), PlistValue::Array(objects));

        let mut buf = Vec::new();
        PlistValue::Dictionary(root)
            .to_writer_binary(&mut buf)
            .unwrap();
        buf
    }

    #[test]
    fn parses_apple_rti_session_with_bitfield_traits() {
        let uuid = *b"0123456789abcdef";
        // EmailAddress (7) << 6 | Search (6) << 14 | secureTextEntry (1 << 24)
        let flags = (7u64 << 6) | (6u64 << 14) | (1u64 << 24);
        let raw = build_sample_rti_archive(
            uuid,
            "user",
            Some("@"),
            Some("example.com"),
            flags,
            Some("email-address"),
            false,
        );

        let session = parse_text_input_session(&raw).unwrap();
        assert_eq!(session.session_uuid, uuid);
        assert_eq!(session.text, "user@example.com");
        assert!(session.traits.is_secure);
        assert_eq!(
            session.traits.keyboard_type,
            Some(KeyboardType::EmailAddress)
        );
        assert_eq!(session.traits.return_key_type, Some(ReturnKeyType::Search));
        assert_eq!(
            session.traits.text_content_type.as_deref(),
            Some("email-address")
        );
        assert_eq!(session.traits.title.as_deref(), Some("Sign In"));
        assert_eq!(session.traits.prompt.as_deref(), Some("Enter your email"));
        assert_eq!(
            session.traits.bundle_id.as_deref(),
            Some("com.example.StreamApp")
        );
        assert_eq!(session.traits.app_name.as_deref(), Some("Stream App"));
        assert_eq!(
            session.traits.associated_domains,
            vec!["example.com", "auth.example.com"]
        );
    }

    #[test]
    fn marks_pin_entry_sessions_as_secure() {
        let uuid = *b"fedcba9876543210";
        let flags = (4u64 << 6) | (9u64 << 14); // NumberPad, Done, secure bit 0
        let raw = build_sample_rti_archive(uuid, "12", None, None, flags, None, true);
        let session = parse_text_input_session(&raw).unwrap();
        assert!(session.traits.is_secure);
        assert_eq!(session.traits.keyboard_type, Some(KeyboardType::NumberPad));
        assert_eq!(session.traits.return_key_type, Some(ReturnKeyType::Done));
    }

    #[test]
    fn encodes_and_reads_back_rti_text_operations() {
        let uuid = *b"0123456789abcdef";

        let ins = encode_rti_insert(&uuid, "hello").unwrap();
        let archive = KeyedArchive::from_bytes(&ins).unwrap();
        let got_uuid = archive
            .get_path(&["textOperations", "targetSessionUUID"])
            .and_then(|v| archive.as_uuid_bytes(v));
        assert_eq!(got_uuid.as_deref(), Some(uuid.as_slice()));
        let got_text = archive
            .get_path(&["textOperations", "keyboardOutput", "insertionText"])
            .and_then(|v| archive.as_string(v));
        assert_eq!(got_text.as_deref(), Some("hello"));

        let del = encode_rti_delete_backward(&uuid, 4).unwrap();
        let del_arch = KeyedArchive::from_bytes(&del).unwrap();
        let got_del = del_arch
            .get_path(&["textOperations", "keyboardOutput", "deletionCount"])
            .and_then(|v| del_arch.as_u64(v));
        assert_eq!(got_del, Some(4));

        let clr = encode_rti_clear(&uuid).unwrap();
        let clr_arch = KeyedArchive::from_bytes(&clr).unwrap();
        let got_assert = clr_arch
            .get_path(&["textOperations", "textToAssert"])
            .and_then(|v| clr_arch.as_string(v));
        assert_eq!(got_assert.as_deref(), Some(""));

        let sub = encode_rti_submit(&uuid).unwrap();
        let sub_arch = KeyedArchive::from_bytes(&sub).unwrap();
        let got_sub = sub_arch
            .get_path(&["textOperations", "keyboardOutput", "insertionText"])
            .and_then(|v| sub_arch.as_string(v));
        assert_eq!(got_sub.as_deref(), Some("\n"));

        assert!(encode_rti_insert(&[1, 2, 3], "bad uuid").is_err());
    }

    #[test]
    fn merges_incremental_text_update_preserving_traits() {
        let uuid = *b"0123456789abcdef";
        let flags = (3u64 << 6) | (1u64 << 14); // Url, Go
        let initial_raw =
            build_sample_rti_archive(uuid, "https://", None, None, flags, Some("URL"), false);
        let initial = parse_text_input_session(&initial_raw).unwrap();

        let partial = RtiPayload {
            session_uuid: Some(uuid.to_vec()),
            text: Some("https://example.com".to_string()),
            traits: None,
        };
        let merged = partial.merge_into(Some(&initial)).unwrap();
        assert_eq!(merged.text, "https://example.com");
        assert_eq!(merged.traits.keyboard_type, Some(KeyboardType::Url));
        assert_eq!(merged.traits.return_key_type, Some(ReturnKeyType::Go));
        assert_eq!(merged.traits.title.as_deref(), Some("Sign In"));

        // Different session UUID resets traits rather than leaking previous field's traits.
        let other = RtiPayload {
            session_uuid: Some(b"fedcba9876543210".to_vec()),
            text: Some("new".to_string()),
            traits: None,
        };
        let reset = other.merge_into(Some(&merged)).unwrap();
        assert_eq!(reset.text, "new");
        assert_eq!(reset.traits, TextInputTraits::default());
    }
}
