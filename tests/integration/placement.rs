use laravel::numeric::Decimal;
use laravel::testing::TestResponse;
use laravel::testing::prelude::*;
use rusty_register::events::OrderSaving;
use rusty_register::models::product::Product;
use rusty_register::models::sales::{Order, OrderPayment};
use rusty_register_inpost_pay::models::{Attempt, Basket};
use rusty_register_inpost_pay::{Consent, InPostPay, Requirement};
use serde_json::Value;

use crate::support::{self, app, confirm, fresh, order_request, orders_of};

fn cents(amount: &Option<Decimal>) -> i64 {
    rusty_register_inpost_pay::money::cents(&amount.clone().unwrap_or_default())
}

/// A browser whose cart of `quantity` products at `price` InPost has bound and confirmed.
async fn bound(app: &Application, price: &str, quantity: u32) -> (TestResponse, Basket, Product, Value) {
    let product = support::product(price, 10).await.unwrap();
    let browser = support::shopper(app, &product, quantity).await;
    let (_, basket) = support::bind(app, &browser).await;
    let details = confirm(app, &basket).await.json();

    (browser, basket, product, details)
}

use support::place;

async fn attempts(basket: &Basket) -> Vec<Attempt> {
    Attempt::query()
        .filter(Attempt::basket_id.eq(basket.id))
        .get()
        .await
        .unwrap()
}

/// Each money scenario's outcome, for the delivery report.
pub fn evidence(scenario: &str, basket: &Basket, order: Option<&Order>, amount: i64, state: &str) {
    println!(
        "EVIDENCE scenario={scenario} basket={} order={} amount_minor={amount} state={state}",
        basket.id,
        order.map_or_else(|| String::from("-"), |order| order.increment_id.clone()),
    );
}

#[laravel::test(app = app)]
async fn the_order_costs_what_the_cart_and_the_basket_showed(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (browser, basket, _, details) = bound(&app, "123.00", 2).await;

    let before_binding = browser.json()["data"]["grand_total"].clone();
    assert_eq!(support::cents(&before_binding), 24600);
    assert_eq!(
        support::cents(&details["summary"]["basket_final_price"]["gross"]),
        24600
    );
    let courier = support::cents(&details["delivery"][1]["delivery_price"]["gross"]);
    assert_eq!(courier, 1599);

    let placed = place(&app, &order_request(&basket, 261.99, "COURIER")).await;
    placed.assert_created().assert_json(json!({
        "order_details": {
            "basket_id": basket.id.to_string(),
            "order_merchant_status_description": "Oczekuje na płatność",
            "order_base_price": { "net": 200.0, "gross": 246.0, "vat": 46.0 },
            "order_final_price": { "net": 213.0, "gross": 261.99, "vat": 48.99 },
            "currency": "PLN",
        },
        "delivery": { "delivery_type": "COURIER", "delivery_price": { "gross": 15.99 } },
    }));

    let [order] = orders_of(&basket).await.try_into().expect("one order");
    assert_eq!(cents(&order.grand_total), 26199);
    assert_eq!(cents(&order.tax_amount), 4899);
    assert_eq!(order.shipping_tax_amount, "2.99".parse::<Decimal>()?);
    assert_eq!(order.status.as_deref(), Some(Order::STATUS_PENDING_PAYMENT));
    assert_eq!(order.shipping_method.as_deref(), Some("flatrate_flatrate"));
    let payment = OrderPayment::query()
        .filter(OrderPayment::order_id.eq(order.id))
        .first()
        .await?
        .expect("the order's payment");
    assert_eq!(
        (payment.method.as_str(), payment.method_title.as_deref()),
        ("inpost_pay", Some("InPost Pay"))
    );
    assert_eq!(
        placed.json()["order_details"]["customer_order_id"],
        json!(order.increment_id),
    );
    let basket = fresh(&basket).await;
    assert_eq!(basket.order_id, Some(order.id));
    let [attempt] = attempts(&basket).await.try_into().expect("one attempt");
    assert_eq!(
        (attempt.status.as_str(), attempt.order_id, attempt.amount_minor),
        (Attempt::PLACED, Some(order.id), 26199)
    );
    evidence(
        "courier-taxed-shipping",
        &basket,
        Some(&order),
        26199,
        "pending_payment",
    );

    support::get(&app, &format!("/v1/izi/order/{}", order.id))
        .await
        .assert_ok()
        .assert_json(placed.json());

    Ok(())
}

#[laravel::test(app = app)]
async fn the_shop_checkout_never_offers_inpost_pay(app: Application) -> laravel::Result<()> {
    let product = support::product("123.00", 10).await?;
    let browser = support::shopper(&app, &product, 1).await;
    let address = json!({
        "first_name": "Anna", "last_name": "Nowak", "email": "anna@example.test",
        "address": ["Prosta 2"], "city": "Warszawa", "country": "PL", "state": "",
        "postcode": "00-002", "phone": "600200300", "use_for_shipping": true,
    });

    app.post("/api/checkout/onepage/addresses")
        .with_cookies_from(&browser)
        .json(json!({ "billing": address }))
        .await
        .assert_ok();
    app.post("/api/checkout/onepage/shipping-methods")
        .with_cookies_from(&browser)
        .json(json!({ "shipping_method": "flatrate_flatrate" }))
        .await
        .assert_ok()
        .assert_see("cashondelivery")
        .assert_dont_see("inpost_pay");
    app.post("/api/checkout/onepage/payment-methods")
        .with_cookies_from(&browser)
        .json(json!({ "payment": { "method": "inpost_pay" } }))
        .await
        .assert_forbidden();

    Ok(())
}

#[laravel::test(app = app)]
async fn untaxed_shipping_is_quoted_and_ordered_without_vat(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    support::set_config("sales.taxes.categories.shipping", "").await?;
    let (_, basket, _, details) = bound(&app, "123.00", 1).await;

    assert_eq!(
        details["delivery"][1]["delivery_price"],
        json!({ "net": 15.99, "gross": 15.99, "vat": 0.0 })
    );
    assert_eq!(
        details["summary"]["basket_final_price"],
        json!({ "net": 100.0, "gross": 123.0, "vat": 23.0 })
    );

    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created()
        .assert_json(
            json!({ "order_details": { "order_final_price": { "net": 115.99, "gross": 138.99, "vat": 23.0 } } }),
        );
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    assert_eq!(cents(&order.grand_total), 13899);
    assert_eq!(cents(&order.tax_amount), 2300);
    evidence(
        "courier-untaxed-shipping",
        &basket,
        Some(&order),
        13899,
        "pending_payment",
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn a_parcel_locker_order_keeps_its_point(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, _, _) = bound(&app, "99.99", 1).await;

    place(&app, &order_request(&basket, 99.99, "APM"))
        .await
        .assert_created()
        .assert_json(json!({ "delivery": { "delivery_type": "APM", "delivery_point": "WAW01M" } }));
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    assert_eq!(cents(&order.grand_total), 9999);
    assert_eq!(order.shipping_method.as_deref(), Some("free_free"));
    assert_eq!(fresh(&basket).await.delivery_point.as_deref(), Some("WAW01M"));
    evidence("apm-free-delivery", &basket, Some(&order), 9999, "pending_payment");

    let mut pointless = order_request(&basket, 99.99, "APM");
    pointless["delivery"]["delivery_point"] = Value::Null;
    let (_, other, _, _) = bound(&app, "99.99", 1).await;
    pointless["order_details"]["basket_id"] = json!(other.id.to_string());
    place(&app, &pointless).await.assert_unprocessable();
    assert!(orders_of(&other).await.is_empty());

    Ok(())
}

#[laravel::test(app = app)]
async fn a_price_change_after_binding_refuses_the_order(app: Application) -> laravel::Result<()> {
    let (_http, operator) = support::operator();
    let (_, basket, product, _) = bound(&app, "123.00", 1).await;

    support::reprice(&product, "150.00").await?;

    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_status(409)
        .assert_json(json!({ "error_code": "AMOUNT_CHANGED" }));
    assert!(orders_of(&basket).await.is_empty());
    let [attempt] = attempts(&basket).await.try_into().expect("one attempt");
    assert_eq!(
        (attempt.status.as_str(), attempt.reason.as_deref()),
        (Attempt::REFUSED, Some("AMOUNT_CHANGED"))
    );
    evidence("price-changed", &basket, None, 13899, "refused AMOUNT_CHANGED");

    let shown = support::get(&app, &format!("/v1/izi/basket/{}", basket.id)).await;
    assert_eq!(shown.json()["summary"]["basket_final_price"]["gross"], 150.0);
    let _ = operator;

    place(&app, &order_request(&basket, 165.99, "COURIER"))
        .await
        .assert_created();
    assert_eq!(orders_of(&basket).await.len(), 1);

    Ok(())
}

#[laravel::test(app = app)]
async fn an_amount_the_shop_did_not_quote_refuses_the_order(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, _, _) = bound(&app, "123.00", 1).await;

    place(&app, &order_request(&basket, 123.00, "COURIER"))
        .await
        .assert_status(409)
        .assert_json(json!({ "error_code": "AMOUNT_CHANGED" }));
    assert!(orders_of(&basket).await.is_empty());
    assert!(fresh(&basket).await.order_id.is_none());
    evidence("amount-mismatch", &basket, None, 12300, "refused AMOUNT_CHANGED");

    Ok(())
}

#[laravel::test(app = app)]
async fn a_product_out_of_stock_refuses_the_order(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, product, _) = bound(&app, "123.00", 2).await;

    support::restock(&product, 1).await?;

    let refused = place(&app, &order_request(&basket, 261.99, "COURIER")).await;
    refused.assert_status(409);
    assert!(orders_of(&basket).await.is_empty());
    let [attempt] = attempts(&basket).await.try_into().expect("one attempt");
    assert_eq!(attempt.status, Attempt::REFUSED);
    evidence(
        "out-of-stock",
        &basket,
        None,
        26199,
        &format!("refused {}", refused.json()["error_code"].as_str().unwrap_or_default()),
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn the_terms_must_be_accepted_at_their_current_version(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, _, _) = bound(&app, "123.00", 1).await;

    let mut declined = order_request(&basket, 138.99, "COURIER");
    declined["consents"] =
        json!([{ "consent_id": "terms", "consent_version": support::TERMS_VERSION, "is_accepted": false }]);
    place(&app, &declined).await.assert_unprocessable();

    let mut outdated = order_request(&basket, 138.99, "COURIER");
    outdated["consents"] = json!([{ "consent_id": "terms", "consent_version": "2020-01", "is_accepted": true }]);
    place(&app, &outdated).await.assert_unprocessable();

    let mut missing = order_request(&basket, 138.99, "COURIER");
    missing["consents"] = json!([]);
    place(&app, &missing).await.assert_unprocessable();

    assert!(orders_of(&basket).await.is_empty());
    evidence("missing-consent", &basket, None, 13899, "refused 422");

    Ok(())
}

#[laravel::test(app = app)]
async fn placing_again_returns_the_stored_order(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, _, _) = bound(&app, "123.00", 1).await;
    let order = order_request(&basket, 138.99, "COURIER");

    let (first, second) = tokio::join!(place(&app, &order), place(&app, &order));
    first.assert_created();
    second.assert_created();
    assert_eq!(first.json(), second.json());

    let mut changed = order.clone();
    changed["order_details"]["basket_price"]["gross"] = json!(1.0);
    place(&app, &changed).await.assert_created().assert_json(first.json());

    let [placed] = orders_of(&basket).await.try_into().expect("exactly one order");
    assert_eq!(attempts(&basket).await.len(), 1);
    evidence("repeated-placement", &basket, Some(&placed), 13899, "pending_payment");

    Ok(())
}

#[laravel::test(app = app)]
async fn the_shop_checkout_and_inpost_never_both_order_a_cart(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();

    let (browser, basket, _, _) = bound(&app, "123.00", 1).await;
    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created();
    let refused = support::regular_checkout(&app, &browser).await;
    assert!(
        !refused.status().is_success(),
        "the shop refuses the ordered cart: {}",
        refused.text()
    );
    assert_eq!(
        orders_of(&basket).await.len(),
        1,
        "the shop's checkout does not order the cart again"
    );
    let late_checkout = OrderSaving {
        data: json!({ "cart_id": fresh(&basket).await.cart_id }),
    }
    .dispatch()
    .await
    .expect_err("an order of the cart InPost Pay ordered is refused");
    assert_eq!(late_checkout.status().as_u16(), 409);

    let (browser, basket, _, _) = bound(&app, "123.00", 1).await;
    support::regular_checkout(&app, &browser).await.assert_ok();
    let [order] = orders_of(&basket).await.try_into().expect("the shop's order");
    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_status(409);
    assert_eq!(
        orders_of(&basket).await.len(),
        1,
        "InPost does not order a cart the shop ordered"
    );
    assert!(fresh(&basket).await.order_id.is_none());
    evidence(
        "shop-checkout-first",
        &basket,
        Some(&order),
        13899,
        "refused for InPost",
    );

    Ok(())
}

#[laravel::test(app = app)]
async fn the_customer_returns_to_their_order(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (browser, basket, _, _) = bound(&app, "123.00", 1).await;

    app.get("/inpost-pay/finish")
        .with_cookies_from(&browser)
        .await
        .assert_redirect_contains("/checkout/cart");

    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");

    app.post("/inpost-pay/key")
        .with_cookies_from(&browser)
        .json(json!({ "existing": true }))
        .await
        .assert_ok()
        .assert_json(json!({ "key": null, "redirect": "http://localhost/inpost-pay/finish" }));
    app.get("/inpost-pay/finish")
        .with_cookies_from(&browser)
        .follow_redirects()
        .await
        .assert_ok()
        .assert_see(&order.increment_id)
        .assert_see("<inpost-thank-you");

    let stranger = support::shopper(&app, &support::product("10.00", 5).await?, 1).await;
    app.get("/inpost-pay/finish")
        .with_cookies_from(&stranger)
        .await
        .assert_redirect_contains("/checkout/cart");

    Ok(())
}

fn app_with_newsletter_and_privacy() -> Application {
    support::configure()
        .with_config(|config, _| {
            config.section_mut::<InPostPay>().consents = vec![
                Consent {
                    consent_id: String::from("privacy"),
                    consent_link: String::from("https://shop.test/privacy"),
                    label_link: String::from("Polityka prywatności"),
                    consent_description: String::from("Akceptuję politykę prywatności."),
                    consent_version: String::from("3"),
                    requirement_type: Requirement::RequiredOnce,
                },
                Consent {
                    consent_id: String::from("newsletter"),
                    consent_link: String::from("https://shop.test/newsletter"),
                    label_link: String::from("Newsletter"),
                    consent_description: String::from("Chcę otrzymywać newsletter."),
                    consent_version: String::from("1"),
                    requirement_type: Requirement::Optional,
                },
            ];
        })
        .create()
}

#[laravel::test(app = app_with_newsletter_and_privacy)]
async fn consents_the_host_configures_are_shown_and_enforced(app: Application) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (_, basket, _, details) = bound(&app, "123.00", 1).await;
    let shown: Vec<&str> = details["consents"]
        .as_array()
        .expect("consents")
        .iter()
        .map(|consent| consent["consent_id"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(shown, ["terms", "privacy", "newsletter"]);

    place(&app, &order_request(&basket, 138.99, "COURIER"))
        .await
        .assert_unprocessable();
    assert!(orders_of(&basket).await.is_empty());

    let mut accepted = order_request(&basket, 138.99, "COURIER");
    accepted["consents"]
        .as_array_mut()
        .expect("consents")
        .push(json!({ "consent_id": "privacy", "consent_version": "3", "is_accepted": true }));
    place(&app, &accepted).await.assert_created();
    assert_eq!(
        orders_of(&basket).await.len(),
        1,
        "the optional newsletter is not needed"
    );

    Ok(())
}

fn with_versioned_documents() -> Application {
    support::configure()
        .with_env("INPOST_PAY_DOCUMENT_LOCALE", "pl")
        .seed(async || {
            use laravel::model::create;
            use rusty_register::models::core::{Channel, Locale};
            let channel = Channel::find_or_fail(1u32).await?;
            let polish = match Locale::query().filter(Locale::code.eq("pl")).first().await? {
                Some(locale) => locale,
                None => {
                    create!(Locale {
                        code: "pl",
                        name: "Polski"
                    })
                    .await?
                }
            };
            if !channel
                .locales()
                .query()
                .filter(Locale::id.eq(polish.id))
                .exists()
                .await?
            {
                channel.locales().attach(&polish).await?;
            }
            Ok(())
        })
        .with_config(|config, _| {
            config.section_mut::<InPostPay>().document_url =
                Some(|role, id, locale| format!("https://shop.test/{locale}/documents/{role}/{id}"));
        })
        .create()
}

async fn publish_document(role: &str) -> laravel::Result<(u32, u32)> {
    use laravel::model::create;
    use rusty_register::cms::documents;
    use rusty_register::models::cms::{Page, PageTranslation};

    let page = Page::factory().create().await?;
    page.channels().sync([1_u32]).await?;
    create!(PageTranslation::factory() {
        cms_page_id: page.id,
        locale: "pl",
        url_key: role,
        page_title: format!("Shop {role}")
    })
    .await?;
    documents::assign(1, role, page.id, true).await?;
    let version = documents::required(1, "pl")
        .await?
        .into_iter()
        .find(|document| document.role == role)
        .expect("assigned document")
        .version
        .id;
    Ok((page.id, version))
}

async fn revise_terms(page: u32) -> laravel::Result<u32> {
    use rusty_register::cms::versions;

    let draft = versions::draft(
        page,
        "pl",
        serde_json::from_value(json!({
            "page_title":"New terms", "url_key":"terms", "html_content":"<p>New text.</p>"
        }))?,
    )
    .await?;
    Ok(versions::publish(page, draft.id).await?.id)
}

fn answers(details: &Value) -> Value {
    Value::Array(
        details["consents"]
            .as_array()
            .expect("displayed documents")
            .iter()
            .map(|document| {
                json!({"consent_id": document["consent_id"],
            "consent_version": document["consent_version"], "is_accepted": true})
            })
            .collect(),
    )
}

#[laravel::test(app = with_versioned_documents)]
async fn versioned_documents_require_every_displayed_consent_and_store_the_exact_versions(
    app: Application,
) -> laravel::Result<()> {
    use rusty_register::cms::documents;
    let (_http, _operator) = support::operator();
    let (page, terms) = publish_document("terms").await?;
    let (_, privacy) = publish_document("privacy").await?;
    let (_, basket, _, details) = bound(&app, "123.00", 1).await;
    assert_eq!(
        details["consents"][0]["consent_link"],
        format!("https://shop.test/pl/documents/terms/{terms}")
    );
    assert_eq!(
        details["consents"][1]["consent_link"],
        format!("https://shop.test/pl/documents/privacy/{privacy}")
    );
    let mut request = order_request(&basket, 138.99, "COURIER");
    request["consents"] = answers(&details);
    request["consents"][1]["is_accepted"] = json!(false);
    place(&app, &request)
        .await
        .assert_unprocessable()
        .assert_json_path("error_code", "INVALID_REQUEST");
    assert!(orders_of(&basket).await.is_empty());

    request["consents"] = answers(&details);
    let response = place(&app, &request).await;
    response.assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    revise_terms(page).await?;
    let repeated = place(&app, &request).await;
    repeated.assert_created();
    assert_eq!(response.json(), repeated.json());
    assert_eq!(orders_of(&basket).await.len(), 1);
    let saved = documents::for_order(order.id).await?;
    assert_eq!(
        saved
            .iter()
            .map(|d| (d.role.as_str(), d.version_id))
            .collect::<Vec<_>>(),
        [("privacy", privacy), ("terms", terms)]
    );
    assert_eq!(saved[1].content["page_title"], "Shop terms");
    Ok(())
}

#[laravel::test(app = with_versioned_documents)]
async fn versioned_documents_reject_publication_between_display_and_placement_until_the_new_terms_are_accepted(
    app: Application,
) -> laravel::Result<()> {
    let (_http, _operator) = support::operator();
    let (page, _) = publish_document("terms").await?;
    let (_, basket, _, details) = bound(&app, "123.00", 1).await;
    let mut request = order_request(&basket, 138.99, "COURIER");
    request["consents"] = answers(&details);
    let latest = revise_terms(page).await?;
    place(&app, &request)
        .await
        .assert_unprocessable()
        .assert_json_path("error_code", "INVALID_REQUEST");
    assert!(orders_of(&basket).await.is_empty());
    let shown = support::get(&app, &format!("/v1/izi/basket/{}", basket.id)).await;
    shown.assert_ok();
    assert_eq!(shown.json()["consents"][0]["consent_version"], latest.to_string());
    request["consents"] = answers(&shown.json());
    place(&app, &request).await.assert_created();
    let [order] = orders_of(&basket).await.try_into().expect("one order");
    assert_eq!(
        rusty_register::cms::documents::for_order(order.id).await?[0].version_id,
        latest
    );
    Ok(())
}
