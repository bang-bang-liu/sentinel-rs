use serde::{Deserialize, Serialize};

pub const PLUS_FREE_COUPON: &str = "plus-1-month-free";
pub const TEAM_FREE_COUPON: &str = "team-1-month-free";
pub const HALF_PRICE_COUPONS: [&str; 3] = [
    "plus-1-month-50-pct-off",
    "plus-2-months-50-pct-off",
    "plus-3-months-50-pct-off",
];
pub const COUPONS: [&str; 5] = [
    PLUS_FREE_COUPON,
    HALF_PRICE_COUPONS[0],
    HALF_PRICE_COUPONS[1],
    HALF_PRICE_COUPONS[2],
    TEAM_FREE_COUPON,
];

pub fn default_coupons() -> Vec<String> {
    COUPONS.iter().map(|coupon| (*coupon).to_owned()).collect()
}

/// Reject empty, unknown and duplicate selections; preserve catalog request order.
pub fn select_coupons<T: AsRef<str>>(requested: &[T]) -> Result<Vec<&'static str>, &'static str> {
    let selected: Vec<_> = COUPONS
        .iter()
        .copied()
        .filter(|coupon| requested.iter().any(|value| value.as_ref() == *coupon))
        .collect();
    if selected.is_empty() || selected.len() != requested.len() {
        return Err("invalid_coupons");
    }
    Ok(selected)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eligibility {
    Eligible,
    NotEligible,
    Unknown,
}

impl Eligibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eligible => "eligible",
            Self::NotEligible => "not_eligible",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Outcome {
    pub eligibility: Eligibility,
    pub reason: String,
    pub http_status: Option<u16>,
    pub upstream_state: Option<String>,
    pub redemption_status: Option<String>,
    pub attempts: u32,
}

impl Outcome {
    pub fn unknown(reason: &str, status: Option<u16>) -> Self {
        Self {
            eligibility: Eligibility::Unknown,
            reason: reason.into(),
            http_status: status,
            upstream_state: None,
            redemption_status: None,
            attempts: 0,
        }
    }
}

pub fn classify(coupon: &str, status: u16, body: &str) -> Outcome {
    let reason = match status {
        200 => "",
        401 => "auth_required",
        403 => "access_denied",
        429 => "rate_limited",
        500..=599 => "upstream_error",
        _ => "unexpected_response",
    };
    if !reason.is_empty() {
        return Outcome::unknown(reason, Some(status));
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return Outcome::unknown("invalid_response", Some(status));
    };
    if value.get("coupon").and_then(|v| v.as_str()) != Some(coupon) {
        return Outcome::unknown("invalid_response", Some(status));
    }
    let state = value.get("state").and_then(|v| v.as_str()).unwrap_or("");
    let (eligibility, reason) = match state {
        "eligible" => (Eligibility::Eligible, "confirmed"),
        "not_eligible" => (Eligibility::NotEligible, "confirmed"),
        "offline" => (Eligibility::Unknown, "upstream_offline"),
        _ => (Eligibility::Unknown, "unexpected_response"),
    };
    Outcome {
        eligibility,
        reason: reason.into(),
        http_status: Some(status),
        upstream_state: match state {
            "eligible" | "not_eligible" | "offline" => Some(state.into()),
            _ => None,
        },
        redemption_status: None,
        attempts: 0,
    }
}

pub fn aggregate(values: impl IntoIterator<Item = Eligibility>) -> Eligibility {
    let values: Vec<_> = values.into_iter().collect();
    if values.contains(&Eligibility::Eligible) {
        Eligibility::Eligible
    } else if !values.is_empty() && values.iter().all(|v| *v == Eligibility::NotEligible) {
        Eligibility::NotEligible
    } else {
        Eligibility::Unknown
    }
}

pub fn valid_token(token: &str) -> bool {
    !token.is_empty() && token.len() <= 32768 && token.bytes().all(|b| (33..=126).contains(&b))
}
