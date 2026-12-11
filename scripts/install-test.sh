#!/usr/bin/env bash
# Installs this plugin into a fresh shop outside the repository and runs the shop's tests.
#
#   scripts/install-test.sh            # the plugin from this checkout (path dependency)
#   PLUGIN_SOURCE=git scripts/install-test.sh
#                                      # the plugin from its git repository at PLUGIN_REV
#                                      # (default: this checkout's HEAD, which must be pushed)
#
# Needs cargo, psql and a PostgreSQL server whose POSTGRES_URL user may create databases
# (default postgres://postgres@127.0.0.1:5432). It creates, and drops first, the databases
# inpost_pay_host, inpost_pay_host_testing and inpost_pay_host_race.
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)
postgres=${POSTGRES_URL:-postgres://postgres@127.0.0.1:5432}
source=${PLUGIN_SOURCE:-path}
plugin_git=${PLUGIN_GIT:-https://github.com/cieplik206/rusty-register-inpost-pay.git}
plugin_rev=${PLUGIN_REV:-$(git -C "$repo" rev-parse HEAD)}
shop=${HOST_DIR:-$(mktemp -d "${TMPDIR:-/tmp}/inpost-pay-shop.XXXXXX")}

echo "Installing into $shop (plugin from $source)"
tar -C "$repo/host" --dereference \
    --exclude=./target --exclude=./resources --exclude=./public --exclude=./storage --exclude=./.env \
    -cf - . | tar -C "$shop" -xf -

case "$source" in
    path) dependency="rusty-register-inpost-pay = { path = \"$repo\" }" ;;
    git) dependency="rusty-register-inpost-pay = { git = \"$plugin_git\", rev = \"$plugin_rev\" }" ;;
    *) echo "PLUGIN_SOURCE is path or git" >&2; exit 2 ;;
esac
sed -i "s|^rusty-register-inpost-pay = .*|$dependency|" "$shop/Cargo.toml"
grep '^rusty-register' "$shop/Cargo.toml"

for database in inpost_pay_host inpost_pay_host_testing inpost_pay_host_race; do
    psql "$postgres/postgres" -qc "DROP DATABASE IF EXISTS $database WITH (FORCE)"
    psql "$postgres/postgres" -qc "CREATE DATABASE $database"
done

cd "$shop"
sed "s|^DATABASE_URL=.*|DATABASE_URL=$postgres/inpost_pay_host|" .env.example > .env
cargo run --quiet -- rusty-register:publish
cargo run --quiet -- bagisto:install --no-interaction --force
psql "$postgres/inpost_pay_host" -Atc \
    "SELECT tablename FROM pg_tables WHERE tablename LIKE 'inpost_pay_%' ORDER BY 1"

TEST_DATABASE_URL="$postgres/inpost_pay_host_testing" \
RACE_DATABASE_URL="$postgres/inpost_pay_host_race" \
    cargo test -- --nocapture
