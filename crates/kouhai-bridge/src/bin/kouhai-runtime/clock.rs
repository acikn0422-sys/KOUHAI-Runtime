//! UTC seconds for durable state, Instant for process-local polling only.
// Use macOS zone rules per instant without changing the process TZ.
use super::*;
use chrono::{DateTime, FixedOffset, Utc};
use std::ffi::{c_void, CString};
type Ref = *const c_void;
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: Ref, bytes: *const libc::c_char, enc: u32) -> Ref;
    fn CFTimeZoneCreateWithName(alloc: Ref, name: Ref, abbrev: u8) -> Ref;
    fn CFTimeZoneGetSecondsFromGMT(zone: Ref, at: f64) -> f64;
    fn CFRelease(obj: Ref);
}
pub fn utc(t: i64) -> String {
    DateTime::<Utc>::from_timestamp(t, 0)
        .unwrap()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}
pub fn parse(s: &str) -> Result<i64> {
    let t = DateTime::parse_from_rfc3339(s).map_err(|_| INVALID)?;
    if !s.ends_with('Z')
        || t.timestamp_subsec_nanos() != 0
        || !(0..=4102444800).contains(&t.timestamp())
    {
        return Err(INVALID);
    }
    Ok(t.timestamp())
}
// Thread-local to the single writer. No global process-time mutation.
thread_local! {static CONTROLLED:std::cell::Cell<Option<i64>>=const{std::cell::Cell::new(None)};}
pub fn set_controlled(value: Option<i64>) {
    CONTROLLED.set(value)
}
pub fn controlled() -> Option<i64> {
    CONTROLLED.get()
}
pub fn now() -> i64 {
    if let Some(t) = controlled() {
        return t;
    }
    DateTime::<Utc>::from(std::time::SystemTime::now()).timestamp()
}
pub fn zone(p: &Value) -> Result<String> {
    let name = p["timezone"].as_str().ok_or(INVALID)?;
    if name != "system_local" {
        return Ok(name.into());
    }
    let path = std::fs::read_link("/etc/localtime").map_err(|_| "INVALID_TIMEZONE")?;
    path.to_str()
        .and_then(|s| s.split_once("zoneinfo/"))
        .map(|(_, s)| s.to_owned())
        .ok_or("INVALID_TIMEZONE")
}
pub fn local(t: i64, name: &str) -> Result<DateTime<FixedOffset>> {
    let name = CString::new(name).map_err(|_| INVALID)?;
    let null = std::ptr::null();
    // Create rules give us one owned reference each. CFAbsoluteTime starts 2001-01-01.
    let seconds = unsafe {
        let s = CFStringCreateWithCString(null, name.as_ptr(), 0x08000100);
        if s.is_null() {
            return Err(INVALID);
        }
        let z = CFTimeZoneCreateWithName(null, s, 0);
        CFRelease(s);
        if z.is_null() {
            return Err(INVALID);
        }
        let offset = CFTimeZoneGetSecondsFromGMT(z, t as f64 - 978307200.);
        CFRelease(z);
        offset as i32
    };
    let offset = FixedOffset::east_opt(seconds).ok_or(INVALID)?;
    Ok(DateTime::from_timestamp(t, 0)
        .ok_or(INVALID)?
        .with_timezone(&offset))
}
pub fn day(t: i64, name: &str) -> Result<String> {
    Ok(local(t, name)?.date_naive().to_string())
}
pub fn quiet(t: i64, name: &str, p: &Value) -> Result<bool> {
    let q = &p["quiet_hours"];
    let (a, b) = (
        q["start"].as_str().ok_or(INVALID)?,
        q["end"].as_str().ok_or(INVALID)?,
    );
    let hh = local(t, name)?.format("%H:%M").to_string();
    let h = hh.as_str();
    Ok(if a < b {
        a <= h && h < b
    } else {
        h >= a || h < b
    })
}
