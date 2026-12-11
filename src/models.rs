use laravel::model::model;
use laravel::str::Uuid;
use laravel::time::Timestamp;

/// The operator's basket: the shop cart it stands for, whether the app holds it, and the one
/// order, receipt and payment it ends in.
#[model(table = "inpost_pay_baskets")]
pub struct Basket {
    pub id: Uuid,
    pub cart_id: u32,
    #[default]
    pub bound: bool,
    pub order_id: Option<u32>,
    pub receipt: Option<serde_json::Value>,
    pub payment_id: Option<String>,
    pub delivery_point: Option<String>,
    pub synced_hash: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// One placement of a basket that got past the stored receipt: the order it made, or why not.
#[model(table = "inpost_pay_attempts")]
pub struct Attempt {
    pub id: i64,
    pub basket_id: Uuid,
    pub status: String,
    pub reason: Option<String>,
    pub amount_minor: i64,
    pub order_id: Option<u32>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl Attempt {
    pub const PLACED: &str = "placed";
    pub const REFUSED: &str = "refused";
}

/// An operator event applied once, with the answer its repeats get.
#[model(table = "inpost_pay_events")]
pub struct Event {
    #[key]
    pub event_id: String,
    pub basket_id: Uuid,
    pub order_id: Option<u32>,
    pub response: serde_json::Value,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}
