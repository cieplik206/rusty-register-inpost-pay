use laravel::config::Section;
use serde::{Deserialize, Serialize};

const PRODUCTION_API: &str = "https://api.inpost.pl";
const SANDBOX_API: &str = "https://sandbox-api.inpost.pl";
const PRODUCTION_TOKEN: &str = "https://login.inpost.pl/auth/realms/external/protocol/openid-connect/token";
const SANDBOX_TOKEN: &str = "https://sandbox-login.inpost.pl/auth/realms/external/protocol/openid-connect/token";
const PRODUCTION_WIDGET: &str = "https://inpostpay-widget-v2.inpost.pl/inpostpay.widget.v2.js";
const SANDBOX_WIDGET: &str = "https://sandbox-inpostpay-widget-v2.inpost.pl/inpostpay.widget.v2.js";
const PRODUCTION_WIDGET_API: &str = "https://inpostpay-widget-api.inpost.pl";
const SANDBOX_WIDGET_API: &str = "https://sandbox-inpostpay-widget-api.inpost.pl";

/// The `inpost_pay` settings. The integration stays off until `INPOST_PAY_ENABLED` is set and the
/// credentials, a delivery method and the terms are configured.
#[derive(Clone, Debug, Section)]
pub struct InPostPay {
    #[env("INPOST_PAY_ENABLED", default = false)]
    pub enabled: bool,
    /// Talk to InPost's sandbox hosts rather than production.
    #[env("INPOST_PAY_SANDBOX", default = true)]
    pub sandbox: bool,
    /// OAuth client of the merchant's calls to InPost.
    #[env("INPOST_PAY_CLIENT_ID", default = "")]
    pub client_id: String,
    #[env("INPOST_PAY_CLIENT_SECRET", default = "")]
    pub client_secret: String,
    /// The widget's `merchantClientId`.
    #[env("INPOST_PAY_MERCHANT_CLIENT_ID", default = "")]
    pub merchant_client_id: String,
    /// The `merchant_external_id` InPost signs callbacks for; when set, keys of another merchant
    /// are refused.
    #[env("INPOST_PAY_MERCHANT_EXTERNAL_ID", default = "")]
    pub merchant_external_id: String,
    #[env("INPOST_PAY_POS_ID", default = "")]
    pub pos_id: String,
    #[env("INPOST_PAY_API_URL")]
    pub api_url: Option<String>,
    #[env("INPOST_PAY_TOKEN_URL")]
    pub token_url: Option<String>,
    #[env("INPOST_PAY_WIDGET_SCRIPT_URL")]
    pub widget_script_url: Option<String>,
    #[env("INPOST_PAY_WIDGET_API_URL")]
    pub widget_api_url: Option<String>,
    /// Where the Merchant API (`/v1/izi/...`) is mounted; give InPost `https://<shop><prefix>`.
    #[env("INPOST_PAY_MERCHANT_API_PREFIX", default = "/inpost-pay")]
    pub merchant_api_prefix: String,
    /// The shop's shipping method code (`carrier_method`) quoted for parcel lockers (`APM`).
    #[env("INPOST_PAY_APM_SHIPPING_METHOD", default = "")]
    pub apm_shipping_method: String,
    /// The shop's shipping method code quoted for courier delivery (`COURIER`).
    #[env("INPOST_PAY_COURIER_SHIPPING_METHOD", default = "")]
    pub courier_shipping_method: String,
    /// Working days from today the basket promises delivery in.
    #[env("INPOST_PAY_DELIVERY_DAYS", default = 2)]
    pub delivery_days: i64,
    #[env("INPOST_PAY_TERMS_URL", default = "")]
    pub terms_url: String,
    /// The terms' current version; an order needs it accepted.
    #[env("INPOST_PAY_TERMS_VERSION", default = "")]
    pub terms_version: String,
    #[env("INPOST_PAY_TERMS_LABEL", default = "Regulamin sklepu")]
    pub terms_label: String,
    #[env("INPOST_PAY_TERMS_DESCRIPTION", default = "Akceptuję regulamin sklepu.")]
    pub terms_description: String,
    /// Further documents the host shows in the app, set in `with_config`.
    pub consents: Vec<Consent>,
    /// Locale of the documents displayed by the app. Defaults to the channel's locale.
    #[env("INPOST_PAY_DOCUMENT_LOCALE", default = "")]
    pub document_locale: String,
    /// A host opting into immutable CMS documents supplies a public URL for each exact version.
    pub document_url: Option<fn(&str, u32, &str) -> String>,
}

/// The consent id of the shop terms in baskets and orders.
pub const TERMS_CONSENT: &str = "terms";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    pub consent_id: String,
    pub consent_link: String,
    pub label_link: String,
    pub consent_description: String,
    pub consent_version: String,
    pub requirement_type: Requirement,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Requirement {
    #[default]
    Optional,
    RequiredOnce,
    RequiredAlways,
}

impl Requirement {
    pub fn is_required(self) -> bool {
        self != Self::Optional
    }
}

/// How the operator delivers a basket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DeliveryType {
    Apm,
    Courier,
}

impl InPostPay {
    /// Whether the shop offers InPost Pay: enabled, with credentials, a delivery method and terms.
    pub fn is_active(&self) -> bool {
        self.enabled
            && !self.client_id.is_empty()
            && !self.client_secret.is_empty()
            && !self.merchant_client_id.is_empty()
            && (self.document_url.is_some() || (!self.terms_url.is_empty() && !self.terms_version.is_empty()))
            && !self.deliveries().is_empty()
    }

    pub fn api_url(&self) -> &str {
        self.api_url
            .as_deref()
            .unwrap_or(if self.sandbox { SANDBOX_API } else { PRODUCTION_API })
    }

    pub fn token_url(&self) -> &str {
        self.token_url
            .as_deref()
            .unwrap_or(if self.sandbox { SANDBOX_TOKEN } else { PRODUCTION_TOKEN })
    }

    pub fn widget_script_url(&self) -> &str {
        self.widget_script_url.as_deref().unwrap_or(if self.sandbox {
            SANDBOX_WIDGET
        } else {
            PRODUCTION_WIDGET
        })
    }

    pub fn widget_api_url(&self) -> &str {
        self.widget_api_url.as_deref().unwrap_or(if self.sandbox {
            SANDBOX_WIDGET_API
        } else {
            PRODUCTION_WIDGET_API
        })
    }

    /// The delivery types offered, each with the shop's shipping method it is priced with.
    pub fn deliveries(&self) -> Vec<(DeliveryType, &str)> {
        [
            (DeliveryType::Apm, self.apm_shipping_method.as_str()),
            (DeliveryType::Courier, self.courier_shipping_method.as_str()),
        ]
        .into_iter()
        .filter(|(_, method)| !method.is_empty())
        .collect()
    }

    pub fn shipping_method(&self, delivery: DeliveryType) -> Option<&str> {
        self.deliveries()
            .into_iter()
            .find_map(|(offered, method)| (offered == delivery).then_some(method))
    }

    /// The shop terms followed by the host's further documents.
    pub fn all_consents(&self) -> Vec<Consent> {
        let terms = Consent {
            consent_id: TERMS_CONSENT.to_owned(),
            consent_link: self.terms_url.clone(),
            label_link: self.terms_label.clone(),
            consent_description: self.terms_description.clone(),
            consent_version: self.terms_version.clone(),
            requirement_type: Requirement::RequiredAlways,
        };

        std::iter::once(terms).chain(self.consents.iter().cloned()).collect()
    }
}
