use chrono::{DateTime, Datelike, Days, FixedOffset, Local, LocalResult, NaiveDate, TimeZone, Utc};

const MIN_OFFSET_MINUTES: i32 = -840;
const MAX_OFFSET_MINUTES: i32 = 840;

pub(super) fn rolling_ms(period: &str) -> Option<i64> {
    let hours = match period {
        "1h" => 1_i64,
        "2h" => 2_i64,
        "4h" => 4_i64,
        "8h" => 8_i64,
        "12h" => 12_i64,
        "24h" => 24_i64,
        _ => return None,
    };
    Some(hours * 3_600_000)
}

/// Returns start-inclusive/end-exclusive UTC milliseconds and the UTC offset in
/// minutes at the start boundary (or the supplied fixed offset).
pub fn bounds(
    period: &str,
    now: DateTime<Utc>,
    offset_minutes: Option<i32>,
) -> Result<(i64, i64, i32), String> {
    let fixed_offset = match offset_minutes {
        Some(minutes) => {
            if !(MIN_OFFSET_MINUTES..=MAX_OFFSET_MINUTES).contains(&minutes) {
                return Err(format!("offset minutes out of range: {minutes}"));
            }
            Some(
                FixedOffset::east_opt(minutes * 60)
                    .ok_or_else(|| format!("invalid offset minutes: {minutes}"))?,
            )
        }
        None => None,
    };

    if let Some(window_ms) = rolling_ms(period) {
        let end_ms = now.timestamp_millis();
        let start_ms = end_ms
            .checked_sub(window_ms)
            .ok_or_else(|| format!("millisecond underflow for {period} period"))?;
        if end_ms <= start_ms {
            return Err("period end must be after start".to_owned());
        }
        let result_offset = match fixed_offset.as_ref() {
            Some(offset) => offset.local_minus_utc() / 60,
            None => {
                let start = Utc
                    .timestamp_millis_opt(start_ms)
                    .single()
                    .ok_or_else(|| format!("invalid start time for {period} period"))?;
                start.with_timezone(&Local).offset().local_minus_utc() / 60
            }
        };
        return Ok((start_ms, end_ms, result_offset));
    }

    let today = match fixed_offset.as_ref() {
        Some(offset) => now.with_timezone(offset).date_naive(),
        None => now.with_timezone(&Local).date_naive(),
    };

    let (start_date, end_date) = match period {
        "today" => (today, next_date(today)?),
        "7d" => (
            today
                .checked_sub_days(Days::new(6))
                .ok_or_else(|| "date underflow for 7d period".to_owned())?,
            next_date(today)?,
        ),
        "month" => {
            let start = NaiveDate::from_ymd_opt(today.year(), today.month(), 1)
                .ok_or_else(|| "invalid month start date".to_owned())?;
            let (end_year, end_month) = if today.month() == 12 {
                (
                    today
                        .year()
                        .checked_add(1)
                        .ok_or_else(|| "year overflow for month period".to_owned())?,
                    1,
                )
            } else {
                (today.year(), today.month() + 1)
            };
            let end = NaiveDate::from_ymd_opt(end_year, end_month, 1)
                .ok_or_else(|| "invalid month end date".to_owned())?;
            (start, end)
        }
        other => {
            let (start, end) = parse_date_range(other)?;
            (start, next_date(end)?)
        }
    };

    let start = midnight_utc(start_date, fixed_offset.as_ref())?;
    let end = midnight_utc(end_date, fixed_offset.as_ref())?;
    if end <= start {
        return Err("period end must be after start".to_owned());
    }

    let result_offset = match fixed_offset {
        Some(offset) => offset.local_minus_utc() / 60,
        None => start.with_timezone(&Local).offset().local_minus_utc() / 60,
    };

    Ok((
        start.timestamp_millis(),
        end.timestamp_millis(),
        result_offset,
    ))
}

fn next_date(date: NaiveDate) -> Result<NaiveDate, String> {
    date.checked_add_days(Days::new(1))
        .ok_or_else(|| format!("date overflow after {date}"))
}

fn parse_date_range(value: &str) -> Result<(NaiveDate, NaiveDate), String> {
    let (start, end) = value
        .split_once("..")
        .ok_or_else(|| format!("invalid period: {value}"))?;
    let start = parse_date(start)?;
    let end = parse_date(end)?;
    if start > end {
        return Err(format!("invalid date range: start is after end in {value}"));
    }
    Ok((start, end))
}

fn parse_date(value: &str) -> Result<NaiveDate, String> {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes[..4].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[5..7].iter().all(|byte| byte.is_ascii_digit())
        || !bytes[8..].iter().all(|byte| byte.is_ascii_digit())
    {
        return Err(format!("invalid date: {value}"));
    }
    NaiveDate::parse_from_str(value, "%Y-%m-%d").map_err(|_| format!("invalid date: {value}"))
}

fn midnight_utc(
    date: NaiveDate,
    fixed_offset: Option<&FixedOffset>,
) -> Result<DateTime<Utc>, String> {
    let naive = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| format!("invalid midnight for {date}"))?;
    match fixed_offset {
        Some(offset) => offset
            .from_local_datetime(&naive)
            .single()
            .map(|datetime| datetime.with_timezone(&Utc))
            .ok_or_else(|| format!("invalid local midnight for {date}")),
        None => match Local.from_local_datetime(&naive) {
            LocalResult::Single(datetime) => Ok(datetime.with_timezone(&Utc)),
            LocalResult::Ambiguous(earliest, _latest) => Ok(earliest.with_timezone(&Utc)),
            LocalResult::None => Err(format!("local midnight does not exist for {date}")),
        },
    }
}
