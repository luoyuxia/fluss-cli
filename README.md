<!-- SPDX-License-Identifier: Apache-2.0 -->

# fluss-cli

A Rust command-line client for Apache Fluss. Query log tables with SQL, check
cluster health, and inspect consumer lag from the same terminal.

![An interactive Fluss session listing databases, switching to shop, querying orders, checking cluster health, completing SQL with Tab, and inspecting buckets](docs/images/interactive.gif)

## Quick start

Use Rust 1.95 or later and a running Fluss cluster. From the repository root,
build the CLI and add it to your current shell's path.

```sh
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
fluss-cli cluster health
fluss-cli
```

Running `fluss-cli` in a terminal opens the interactive shell. The default
bootstrap server is `127.0.0.1:9123` and the default database is `fluss`.
Use `-b` (`--bootstrap-server`) to connect to another cluster.

```sh
fluss-cli -b fluss.example.com:9123
```

In the shell, try `\databases`, type `\?` for help, or use `\q` to quit.

## Interactive shell

The examples use an existing log table, `shop.orders`, with columns
`order_id`, `city`, and `amount`. Start `fluss-cli` and switch databases
with `\use shop`. You can also start in that database with `fluss-cli -d shop`.

Use `\tables` to list tables in the current database. DataFusion's `SHOW TABLES;`
lists tables across all visible schemas, including `information_schema`.

End SQL statements with `;`. For commands starting with `\`, the trailing `;` is optional.

```text
\databases
\use shop
\tables
SELECT * FROM orders LIMIT 5;
\cluster health

SELECT city, SUM(amount) AS sales
FROM orders
GROUP BY city ORDER BY sales DESC;

\buckets orders
```

Press **Tab** to complete input, **Ctrl+R** to search history, and **Ctrl+C** to
cancel. Use `\clear` or **Ctrl+L** to clear the results and `\q` to exit.

In an interactive color terminal, the connection header stays at the top while
the wave scrolls away with the first results. Quitting restores the previous
terminal screen. Use `fluss-cli --no-pin` to keep the session in your terminal's
scrollback.

## Fluss commands

Use `\use shop` to switch databases in a session. For a single command,
pass `-d shop` to `fluss-cli`.

| Interactive shell | System shell | Shows |
| --- | --- | --- |
| `\databases` | `fluss-cli databases` | Fluss databases |
| `\tables` | `fluss-cli -d shop tables` | Tables in the selected database |
| `\cluster nodes` | `fluss-cli cluster nodes` | Coordinator and tablet server addresses |
| `\cluster health` | `fluss-cli cluster health` | Replica and leader availability |
| `\buckets shop.orders` | `fluss-cli buckets shop.orders` | Leaders and the offset range of each bucket |
| `\group list` | `fluss-cli group list` | Groups with committed offsets |
| `\group describe billing --table shop.orders` | `fluss-cli group describe billing --table shop.orders` | Committed offsets and lag per bucket |

![Cluster nodes and health on a local Fluss cluster with three tablet servers](docs/images/cluster.png)

### Read consumer lag

Use `\group list` to find a group on your cluster. The example below uses
`billing`. Inspecting a group leaves its offsets unchanged.

On a new cluster, `\group list` may report that `sys.consumer_offsets` is
unavailable. Try again after a consumer has committed offsets.

![The billing group is caught up on bucket 0 and behind on buckets 1 and 2](docs/images/consumer-lag.png)

On bucket 1, the next offset to consume is **2** and the exclusive end offset is
**4**, so the lag is **2**. A dash means the group has no commit for that bucket
or the committed offset falls outside the retained range.

For partitioned tables, pass `--partition NAME` to `buckets` or `group describe`.
To find the offset for a timestamp in each bucket, use `--at` with an RFC 3339 timestamp.

```sh
fluss-cli buckets shop.orders --at 2026-01-01T00:00:00Z
```

## Scripts and JSON

Use `-e` to run one statement and exit. Choose `-o json` for a JSON array or
`-o jsonl` for one object per line. The default is `table`.

```sh
fluss-cli -d shop -e 'SELECT COUNT(*) AS total FROM orders' -o json
```

```json
[{"total":6}]
```

When standard input is a pipe or file, the CLI reads a script. End each SQL
statement with `;` and start the next statement or command on a new line.

```sh
fluss-cli -d shop -o jsonl <<'SQL'
SELECT * FROM orders ORDER BY amount DESC LIMIT 3;
\buckets orders
SQL
```

## Connection settings

| Option | Environment variable | Default |
| --- | --- | --- |
| `-b, --bootstrap-server` | `FLUSS_BOOTSTRAP_SERVERS` | `127.0.0.1:9123` |
| `-d, --database` | `FLUSS_DATABASE` | `fluss` |
| `--profile` | `FLUSS_PROFILE` | No named profile |
| `--timeout` | — | 30 seconds per command |

A profile selects a server list from an environment variable. An explicit
`-b` overrides the profile. Separate multiple addresses with commas.
Without a named profile, the header shows `dev` for `127.0.0.1:9123` or
`localhost:9123` and `direct` for other addresses.

```sh
export FLUSS_DEV_BOOTSTRAP_SERVERS=127.0.0.1:9123
fluss-cli --profile dev cluster nodes
```

## SQL support

Use `SELECT` and `INSERT INTO` on log tables. Reads stop at the end offsets
captured when [Apache DataFusion](https://datafusion.apache.org/) plans the query.
Use a qualified table name such as `shop.orders` to query another database
without switching the current one.

The CLI does not yet support DDL or continuous
streaming queries. SQL on primary key tables and reads from lake-enabled
tables are also unsupported.

## Development

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

With the example `shop.orders` table available, run the read-only session test.

```sh
cargo test --locked --test cli sql_and_shell_commands_share_the_current_database -- --ignored
```
