use crate::{ApkError, Result};

const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_XML_TYPE: u16 = 0x0003;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;
const RES_XML_END_ELEMENT_TYPE: u16 = 0x0103;

const UTF8_FLAG: u32 = 1 << 8;

const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppOrientation {
    #[default]
    Unspecified,
    Portrait,
    Landscape,
}

#[derive(Debug, Default)]
pub(crate) struct ParsedManifest {
    pub package_name: String,
    pub app_label: Option<String>,
    pub version_name: Option<String>,
    pub version_code: Option<i64>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub launchable_activity: Option<String>,
    pub orientation: AppOrientation,
}

pub(crate) fn parse_manifest(data: &[u8]) -> Result<ParsedManifest> {
    if data.len() < 8 {
        return Err(ApkError::InvalidAxml("file too short".into()));
    }

    let root_type = read_u16(data, 0)?;
    if root_type != RES_XML_TYPE {
        return Err(ApkError::InvalidAxml(format!(
            "unexpected root chunk type: 0x{root_type:04X}"
        )));
    }
    let root_header_size = read_u16(data, 2)? as usize;
    let root_size = read_u32(data, 4)? as usize;
    let end = root_size.min(data.len());

    let mut offset = root_header_size;
    let mut strings: Vec<String> = Vec::new();
    let mut result = ParsedManifest::default();

    // Track current <activity> / <intent-filter> to discover the LAUNCHER activity.
    let mut current_activity: Option<String> = None;
    let mut current_activity_orientation = AppOrientation::Unspecified;
    let mut in_intent_filter = false;
    let mut has_main_action = false;
    let mut has_launcher_category = false;

    while offset + 8 <= end {
        let chunk_type = read_u16(data, offset)?;
        let header_size = read_u16(data, offset + 2)? as usize;
        let chunk_size = read_u32(data, offset + 4)? as usize;
        if chunk_size < 8 || offset + chunk_size > end {
            break;
        }

        let chunk = &data[offset..offset + chunk_size];

        match chunk_type {
            RES_STRING_POOL_TYPE => {
                strings = parse_string_pool(chunk)?;
            }
            RES_XML_START_ELEMENT_TYPE => {
                if chunk.len() >= header_size + 20 {
                    let body = &chunk[header_size..];
                    let name_idx = read_i32(body, 4)?;
                    let attr_start = read_u16(body, 8)? as usize;
                    let attr_size = read_u16(body, 10)? as usize;
                    let attr_count = read_u16(body, 12)? as usize;

                    let tag_name = get_string(&strings, name_idx).unwrap_or("");
                    let attrs = parse_attributes(body, &strings, attr_start, attr_size, attr_count)?;

                    match tag_name {
                        "manifest" => {
                            for attr in &attrs {
                                match attr.name.as_str() {
                                    "package" => {
                                        if let AttrValue::Str(s) = &attr.value {
                                            result.package_name = s.clone();
                                        }
                                    }
                                    "versionName" => {
                                        if let AttrValue::Str(s) = &attr.value {
                                            result.version_name = Some(s.clone());
                                        }
                                    }
                                    "versionCode" => {
                                        if let AttrValue::Int(v) = attr.value {
                                            result.version_code = Some(v as i64);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        "uses-sdk" => {
                            for attr in &attrs {
                                match attr.name.as_str() {
                                    "minSdkVersion" => {
                                        if let AttrValue::Int(v) = attr.value {
                                            result.min_sdk = u32::try_from(v).ok();
                                        }
                                    }
                                    "targetSdkVersion" => {
                                        if let AttrValue::Int(v) = attr.value {
                                            result.target_sdk = u32::try_from(v).ok();
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        "application" => {
                            for attr in &attrs {
                                if attr.name == "label"
                                    && let AttrValue::Str(s) = &attr.value
                                {
                                    result.app_label = Some(s.clone());
                                }
                            }
                        }
                        "activity" | "activity-alias" => {
                            current_activity = attrs.iter().find_map(|a| {
                                if a.name == "name" {
                                    if let AttrValue::Str(s) = &a.value {
                                        return Some(s.clone());
                                    }
                                }
                                None
                            });
                            current_activity_orientation = attrs
                                .iter()
                                .find_map(|a| {
                                    if a.name == "screenOrientation"
                                        && let AttrValue::Int(code) = a.value
                                    {
                                        return Some(parse_screen_orientation(code));
                                    }
                                    None
                                })
                                .unwrap_or(AppOrientation::Unspecified);
                        }
                        "intent-filter" => {
                            if current_activity.is_some() {
                                in_intent_filter = true;
                                has_main_action = false;
                                has_launcher_category = false;
                            }
                        }
                        "action" if in_intent_filter => {
                            if attrs.iter().any(|a| {
                                a.name == "name"
                                    && matches!(
                                        &a.value,
                                        AttrValue::Str(s) if s == "android.intent.action.MAIN"
                                    )
                            }) {
                                has_main_action = true;
                            }
                        }
                        "category" if in_intent_filter => {
                            if attrs.iter().any(|a| {
                                a.name == "name"
                                    && matches!(
                                        &a.value,
                                        AttrValue::Str(s) if s == "android.intent.category.LAUNCHER"
                                    )
                            }) {
                                has_launcher_category = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            RES_XML_END_ELEMENT_TYPE => {
                if chunk.len() >= header_size + 8 {
                    let body = &chunk[header_size..];
                    let name_idx = read_i32(body, 4)?;
                    let tag_name = get_string(&strings, name_idx).unwrap_or("");
                    match tag_name {
                        "intent-filter" => {
                            if in_intent_filter
                                && has_main_action
                                && has_launcher_category
                                && result.launchable_activity.is_none()
                                && let Some(act) = &current_activity
                            {
                                result.launchable_activity =
                                    Some(normalize_activity(&result.package_name, act));
                                result.orientation = current_activity_orientation;
                            }
                            in_intent_filter = false;
                        }
                        "activity" | "activity-alias" => {
                            current_activity = None;
                            current_activity_orientation = AppOrientation::Unspecified;
                            in_intent_filter = false;
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }

        offset += chunk_size;
    }

    if result.package_name.is_empty() {
        return Err(ApkError::InvalidAxml(
            "manifest missing package attribute".into(),
        ));
    }

    Ok(result)
}

fn parse_screen_orientation(code: i32) -> AppOrientation {
    match code {
        1 | 7 | 9 | 12 => AppOrientation::Portrait,
        0 | 6 | 8 | 11 => AppOrientation::Landscape,
        _ => AppOrientation::Unspecified,
    }
}

fn normalize_activity(package_name: &str, activity: &str) -> String {
    if activity.starts_with('.') {
        format!("{package_name}{activity}")
    } else if !activity.contains('.') && !package_name.is_empty() {
        format!("{package_name}.{activity}")
    } else {
        activity.to_string()
    }
}

#[derive(Debug)]
struct Attr {
    name: String,
    value: AttrValue,
}

#[derive(Debug)]
enum AttrValue {
    Str(String),
    Int(i32),
    Other,
}

fn parse_attributes(
    body: &[u8],
    strings: &[String],
    attr_start: usize,
    attr_size: usize,
    attr_count: usize,
) -> Result<Vec<Attr>> {
    if attr_size < 20 {
        return Ok(Vec::new());
    }
    let mut attrs = Vec::with_capacity(attr_count);
    for i in 0..attr_count {
        let off = attr_start + i * attr_size;
        if off + 20 > body.len() {
            break;
        }
        let name_idx = read_i32(body, off + 4)?;
        let raw_val_idx = read_i32(body, off + 8)?;
        let value_type = body[off + 15];
        let value_data = read_i32(body, off + 16)?;

        let name = get_string(strings, name_idx).unwrap_or("").to_string();
        let value = if value_type == TYPE_STRING {
            let idx = if raw_val_idx >= 0 {
                raw_val_idx
            } else {
                value_data
            };
            match get_string(strings, idx) {
                Some(s) => AttrValue::Str(s.to_string()),
                None => AttrValue::Other,
            }
        } else if value_type == TYPE_INT_DEC || value_type == TYPE_INT_HEX {
            AttrValue::Int(value_data)
        } else if raw_val_idx >= 0 {
            match get_string(strings, raw_val_idx) {
                Some(s) => AttrValue::Str(s.to_string()),
                None => AttrValue::Other,
            }
        } else {
            AttrValue::Other
        };

        attrs.push(Attr { name, value });
    }
    Ok(attrs)
}

fn parse_string_pool(chunk: &[u8]) -> Result<Vec<String>> {
    if chunk.len() < 28 {
        return Err(ApkError::InvalidAxml("string pool header too short".into()));
    }
    let header_size = read_u16(chunk, 2)? as usize;
    let string_count = read_u32(chunk, 8)? as usize;
    let flags = read_u32(chunk, 16)?;
    let strings_start = read_u32(chunk, 20)? as usize;
    let is_utf8 = (flags & UTF8_FLAG) != 0;

    let mut out = Vec::with_capacity(string_count);
    for i in 0..string_count {
        let idx_off = header_size + i * 4;
        if idx_off + 4 > chunk.len() {
            break;
        }
        let str_rel = read_u32(chunk, idx_off)? as usize;
        let str_off = strings_start + str_rel;
        if str_off >= chunk.len() {
            out.push(String::new());
            continue;
        }

        if is_utf8 {
            let (_char_len, p1) = read_utf8_len(chunk, str_off);
            let (byte_len, p2) = read_utf8_len(chunk, p1);
            let end = (p2 + byte_len).min(chunk.len());
            out.push(String::from_utf8_lossy(&chunk[p2..end]).into_owned());
        } else {
            let (u16_len, p1) = read_utf16_len(chunk, str_off);
            let byte_end = (p1 + u16_len * 2).min(chunk.len());
            let mut units = Vec::with_capacity(u16_len);
            let mut cur = p1;
            while cur + 2 <= byte_end {
                units.push(u16::from_le_bytes([chunk[cur], chunk[cur + 1]]));
                cur += 2;
            }
            out.push(String::from_utf16_lossy(&units));
        }
    }

    Ok(out)
}

fn read_utf8_len(buf: &[u8], offset: usize) -> (usize, usize) {
    if offset >= buf.len() {
        return (0, offset);
    }
    let first = buf[offset] as usize;
    if (first & 0x80) != 0 && offset + 1 < buf.len() {
        let len = ((first & 0x7F) << 8) | (buf[offset + 1] as usize);
        (len, offset + 2)
    } else {
        (first, offset + 1)
    }
}

fn read_utf16_len(buf: &[u8], offset: usize) -> (usize, usize) {
    if offset + 2 > buf.len() {
        return (0, offset);
    }
    let first = u16::from_le_bytes([buf[offset], buf[offset + 1]]) as usize;
    if (first & 0x8000) != 0 && offset + 4 <= buf.len() {
        let second = u16::from_le_bytes([buf[offset + 2], buf[offset + 3]]) as usize;
        let len = ((first & 0x7FFF) << 16) | second;
        (len, offset + 4)
    } else {
        (first, offset + 2)
    }
}

fn get_string(strings: &[String], idx: i32) -> Option<&str> {
    if idx < 0 {
        return None;
    }
    strings.get(idx as usize).map(String::as_str)
}

fn read_u16(buf: &[u8], offset: usize) -> Result<u16> {
    let bytes: [u8; 2] = buf
        .get(offset..offset + 2)
        .ok_or_else(|| ApkError::InvalidAxml("unexpected EOF reading u16".into()))?
        .try_into()
        .unwrap();
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32(buf: &[u8], offset: usize) -> Result<u32> {
    let bytes: [u8; 4] = buf
        .get(offset..offset + 4)
        .ok_or_else(|| ApkError::InvalidAxml("unexpected EOF reading u32".into()))?
        .try_into()
        .unwrap();
    Ok(u32::from_le_bytes(bytes))
}

fn read_i32(buf: &[u8], offset: usize) -> Result<i32> {
    Ok(read_u32(buf, offset)? as i32)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a valid minimal AXML `AndroidManifest.xml` binary buffer for unit tests.
    pub(crate) fn build_test_manifest(
        package: &str,
        label: &str,
        version_name: &str,
        version_code: i32,
        min_sdk: i32,
        target_sdk: i32,
        activity: &str,
    ) -> Vec<u8> {
        let pool_strings = vec![
            "manifest",
            "package",
            package,
            "versionName",
            version_name,
            "versionCode",
            "uses-sdk",
            "minSdkVersion",
            "targetSdkVersion",
            "application",
            "label",
            label,
            "activity",
            "name",
            activity,
            "intent-filter",
            "action",
            "android.intent.action.MAIN",
            "category",
            "android.intent.category.LAUNCHER",
        ];

        let sp_chunk = encode_string_pool(&pool_strings);

        let mut chunks = Vec::new();
        chunks.extend_from_slice(&sp_chunk);

        // <manifest package="..." versionName="..." versionCode=...>
        chunks.extend_from_slice(&encode_start_element(
            0,
            &[
                (1, TYPE_STRING, 2),
                (3, TYPE_STRING, 4),
                (5, TYPE_INT_DEC, version_code),
            ],
        ));
        // <uses-sdk minSdkVersion=... targetSdkVersion=... />
        chunks.extend_from_slice(&encode_start_element(
            6,
            &[(7, TYPE_INT_DEC, min_sdk), (8, TYPE_INT_DEC, target_sdk)],
        ));
        chunks.extend_from_slice(&encode_end_element(6));

        // <application label="...">
        chunks.extend_from_slice(&encode_start_element(9, &[(10, TYPE_STRING, 11)]));
        // <activity name="...">
        chunks.extend_from_slice(&encode_start_element(12, &[(13, TYPE_STRING, 14)]));
        // <intent-filter>
        chunks.extend_from_slice(&encode_start_element(15, &[]));
        // <action name="android.intent.action.MAIN"/>
        chunks.extend_from_slice(&encode_start_element(16, &[(13, TYPE_STRING, 17)]));
        chunks.extend_from_slice(&encode_end_element(16));
        // <category name="android.intent.category.LAUNCHER"/>
        chunks.extend_from_slice(&encode_start_element(18, &[(13, TYPE_STRING, 19)]));
        chunks.extend_from_slice(&encode_end_element(18));
        chunks.extend_from_slice(&encode_end_element(15));
        chunks.extend_from_slice(&encode_end_element(12));
        chunks.extend_from_slice(&encode_end_element(9));
        chunks.extend_from_slice(&encode_end_element(0));

        let total_size = (8 + chunks.len()) as u32;
        let mut out = Vec::with_capacity(total_size as usize);
        out.extend_from_slice(&RES_XML_TYPE.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&total_size.to_le_bytes());
        out.extend_from_slice(&chunks);
        out
    }

    fn encode_string_pool(strings: &[&str]) -> Vec<u8> {
        let header_size = 28u16;
        let mut offsets = Vec::with_capacity(strings.len());
        let mut data = Vec::new();
        for s in strings {
            offsets.push(data.len() as u32);
            let b = s.as_bytes();
            data.push(b.len() as u8);
            data.push(b.len() as u8);
            data.extend_from_slice(b);
            data.push(0);
        }
        while !data.len().is_multiple_of(4) {
            data.push(0);
        }
        let strings_start = header_size as u32 + (strings.len() as u32) * 4;
        let chunk_size = strings_start + data.len() as u32;

        let mut out = Vec::with_capacity(chunk_size as usize);
        out.extend_from_slice(&RES_STRING_POOL_TYPE.to_le_bytes());
        out.extend_from_slice(&header_size.to_le_bytes());
        out.extend_from_slice(&chunk_size.to_le_bytes());
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // styleCount
        out.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        out.extend_from_slice(&strings_start.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // stylesStart
        for off in offsets {
            out.extend_from_slice(&off.to_le_bytes());
        }
        out.extend_from_slice(&data);
        out
    }

    fn encode_start_element(name_idx: i32, attrs: &[(i32, u8, i32)]) -> Vec<u8> {
        let header_size = 16u16;
        let body_len = 20 + attrs.len() * 20;
        let chunk_size = (header_size as usize + body_len) as u32;
        let mut out = Vec::with_capacity(chunk_size as usize);
        out.extend_from_slice(&RES_XML_START_ELEMENT_TYPE.to_le_bytes());
        out.extend_from_slice(&header_size.to_le_bytes());
        out.extend_from_slice(&chunk_size.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // lineNumber
        out.extend_from_slice(&(-1i32).to_le_bytes()); // comment

        out.extend_from_slice(&(-1i32).to_le_bytes()); // ns
        out.extend_from_slice(&name_idx.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // attributeStart
        out.extend_from_slice(&20u16.to_le_bytes()); // attributeSize
        out.extend_from_slice(&(attrs.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // idIndex
        out.extend_from_slice(&0u16.to_le_bytes()); // classIndex
        out.extend_from_slice(&0u16.to_le_bytes()); // styleIndex

        for &(attr_name, val_type, val_data) in attrs {
            out.extend_from_slice(&(-1i32).to_le_bytes()); // ns
            out.extend_from_slice(&attr_name.to_le_bytes());
            let raw_val = if val_type == TYPE_STRING { val_data } else { -1 };
            out.extend_from_slice(&raw_val.to_le_bytes());
            out.extend_from_slice(&8u16.to_le_bytes()); // Res_value.size
            out.push(0); // res0
            out.push(val_type);
            out.extend_from_slice(&val_data.to_le_bytes());
        }
        out
    }

    fn encode_end_element(name_idx: i32) -> Vec<u8> {
        let header_size = 16u16;
        let chunk_size = 24u32;
        let mut out = Vec::with_capacity(chunk_size as usize);
        out.extend_from_slice(&RES_XML_END_ELEMENT_TYPE.to_le_bytes());
        out.extend_from_slice(&header_size.to_le_bytes());
        out.extend_from_slice(&chunk_size.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&(-1i32).to_le_bytes());
        out.extend_from_slice(&(-1i32).to_le_bytes()); // ns
        out.extend_from_slice(&name_idx.to_le_bytes());
        out
    }
}
