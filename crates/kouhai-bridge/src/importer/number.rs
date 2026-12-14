//! Exact decimal normalization of already validated JSON number lexemes; no f64 hashing.
use super::TimestampUnit;
use std::cmp::Ordering;

pub(super) fn decimal(s: &str) -> Option<(String, i64)> {
    let (mantissa, exp) = s.split_once(['e', 'E']).unwrap_or((s, "0"));
    let exp: i64 = exp.parse().ok()?;
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let fractional = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let mut digits = mantissa.replace('.', "").trim_start_matches('0').to_owned();
    if digits.is_empty() {
        return Some(("0".into(), 0));
    }
    let trimmed = digits.trim_end_matches('0').len();
    let exp = exp
        .checked_sub(fractional as i64)?
        .checked_add((digits.len() - trimmed) as i64)?;
    digits.truncate(trimmed);
    if negative {
        digits.insert(0, '-');
    }
    Some((digits, exp))
}

pub(super) fn compare(a: &(String, i64), b: &(String, i64)) -> Ordering {
    let sign = |s: &str| {
        if s == "0" {
            0
        } else if s.starts_with('-') {
            -1
        } else {
            1
        }
    };
    let sa = sign(&a.0);
    let sb = sign(&b.0);
    if sa != sb {
        return sa.cmp(&sb);
    }
    if sa == 0 {
        return Ordering::Equal;
    }
    let da = a.0.trim_start_matches('-');
    let db = b.0.trim_start_matches('-');
    let order = (da.len() as i64)
        .saturating_add(a.1)
        .cmp(&(db.len() as i64).saturating_add(b.1))
        .then_with(|| {
            da.bytes()
                .chain(std::iter::repeat(b'0'))
                .zip(db.bytes().chain(std::iter::repeat(b'0')))
                .take(da.len().max(db.len()))
                .find_map(|(x, y)| (x != y).then(|| x.cmp(&y)))
                .unwrap_or(Ordering::Equal)
        });
    if sa < 0 {
        order.reverse()
    } else {
        order
    }
}

pub(super) fn seconds(s: &str, unit: TimestampUnit) -> Option<String> {
    let (coefficient, mut exp) = decimal(s)?;
    if unit == TimestampUnit::Milliseconds {
        exp = exp.checked_sub(3)?;
    }
    let n = (coefficient, exp);
    // An explicit supported range, independent of wall-clock time: [year 0001, year 10000).
    if compare(&n, &decimal("-62135596800")?) == Ordering::Less
        || compare(&n, &decimal("253402300800")?) != Ordering::Less
    {
        return None;
    }
    Some(if unit == TimestampUnit::Seconds {
        s.into()
    } else {
        format!("{}e{}", n.0, n.1)
    })
}
