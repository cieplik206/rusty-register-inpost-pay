use laravel::numeric::Decimal;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use serde_json::Value;

/// Grosze of an amount, rounded half away from zero as the shop rounds prices.
pub fn cents(amount: &Decimal) -> i64 {
    let scaled = amount * &Decimal::from(100);
    let half = Decimal::from(1) / Decimal::from(2);
    let rounded = (&scaled.abs() + &half).with_scale(0).to_i64().unwrap_or(i64::MAX);

    if scaled < Decimal::from(0) { -rounded } else { rounded }
}

/// Grosze of an operator amount: a JSON number or numeric string with at most two decimals.
pub fn cents_of(value: &Value) -> Option<i64> {
    let text = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.trim().to_owned(),
        _ => return None,
    };
    let amount: Decimal = text.parse().ok()?;

    (amount.round(2) == amount).then(|| cents(&amount))
}

/// A price as the operator reads it: net, gross and their difference as VAT, to the grosz.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Price {
    pub net: i64,
    pub gross: i64,
}

impl Price {
    pub fn of(gross: &Decimal, net: &Decimal) -> Self {
        Self {
            net: cents(net),
            gross: cents(gross),
        }
    }

    pub fn vat(self) -> i64 {
        self.gross - self.net
    }
}

impl std::ops::Add for Price {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            net: self.net + other.net,
            gross: self.gross + other.gross,
        }
    }
}

pub fn amount(cents: i64) -> f64 {
    cents as f64 / 100.0
}

impl Serialize for Price {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut price = serializer.serialize_struct("Price", 3)?;
        price.serialize_field("net", &amount(self.net))?;
        price.serialize_field("gross", &amount(self.gross))?;
        price.serialize_field("vat", &amount(self.vat()))?;
        price.end()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rounds_half_away_from_zero() {
        assert_eq!(cents(&"10.005".parse().unwrap()), 1001);
        assert_eq!(cents(&"10.0049".parse().unwrap()), 1000);
        assert_eq!(cents(&"-0.005".parse().unwrap()), -1);
        assert_eq!(cents(&"123.4500".parse().unwrap()), 12345);
    }

    #[test]
    fn reads_operator_amounts_to_the_grosz() {
        assert_eq!(cents_of(&json!(307.5)), Some(30750));
        assert_eq!(cents_of(&json!("250.00")), Some(25000));
        assert_eq!(cents_of(&json!(0)), Some(0));
        assert_eq!(cents_of(&json!(1.005)), None);
        assert_eq!(cents_of(&json!("abc")), None);
        assert_eq!(cents_of(&json!(null)), None);
    }

    #[test]
    fn serializes_net_gross_and_vat_as_numbers() {
        let price = Price {
            net: 25000,
            gross: 30750,
        };

        assert_eq!(
            serde_json::to_value(price).unwrap(),
            json!({ "net": 250.0, "gross": 307.5, "vat": 57.5 })
        );
    }
}
