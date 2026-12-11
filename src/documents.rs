use crate::config::{Consent, InPostPay, Requirement, TERMS_CONSENT};
use rusty_register::cms::documents;
use rusty_register::models::{
    checkout::Cart,
    core::{Channel, Locale},
};

/// The version on the operator's screen must be the same ID recorded by the order transaction.
pub async fn for_cart(cart_id: u32, config: &InPostPay) -> laravel::Result<(InPostPay, Option<(String, Vec<u32>)>)> {
    let mut settings = config.clone();
    let Some(url) = config.document_url else {
        return Ok((settings, None));
    };
    let cart = Cart::find_or_fail(cart_id).await?;
    let channel = Channel::find_or_fail(cart.channel_id).await?;
    let locale = if config.document_locale.is_empty() {
        Locale::find_or_fail(channel.default_locale_id).await?.code
    } else {
        config.document_locale.clone()
    };
    let required = documents::required(channel.id, &locale).await?;
    if !required.iter().any(|d| d.role == TERMS_CONSENT) {
        return Err(laravel::Error::msg("Missing published shop terms for InPost Pay"));
    }
    let mut ids = Vec::new();
    for document in required {
        let version = document.version;
        let id = version.id;
        let link = url(&document.role, id, &version.locale);
        let label = version.content["page_title"]
            .as_str()
            .unwrap_or(&document.role)
            .to_owned();
        if document.role == TERMS_CONSENT {
            settings.terms_url = link;
            settings.terms_label = label;
            settings.terms_version = id.to_string();
        } else {
            settings.consents.retain(|c| c.consent_id != document.role);
            settings.consents.push(Consent {
                consent_id: document.role,
                consent_link: link,
                label_link: label.clone(),
                consent_description: label,
                consent_version: id.to_string(),
                requirement_type: Requirement::RequiredAlways,
            });
        }
        ids.push(id);
    }
    Ok((settings, Some((locale, ids))))
}
