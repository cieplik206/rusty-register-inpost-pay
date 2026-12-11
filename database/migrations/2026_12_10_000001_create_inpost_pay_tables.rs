use laravel::db::Transaction;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("inpost_pay_baskets", |table| {
            table.uuid("id").primary();
            table.integer("cart_id").unique();
            table.boolean("bound").default(false);
            table.integer("order_id").nullable().unique();
            table.jsonb("receipt").nullable();
            table.string("payment_id").nullable().unique();
            table.string("delivery_point").nullable();
            table.string("synced_hash").length(64).nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("inpost_pay_attempts", |table| {
            table.id();
            table.uuid("basket_id").index();
            table.string("status").length(16);
            table.string("reason").nullable();
            table.big_integer("amount_minor");
            table.integer("order_id").nullable().unique();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("inpost_pay_events", |table| {
            table.string("event_id").length(128).primary();
            table.uuid("basket_id").index();
            table.integer("order_id").nullable();
            table.jsonb("response");
            table.timestamps();
        })
        .await?;

    Ok(())
}
