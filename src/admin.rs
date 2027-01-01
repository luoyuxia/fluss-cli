// SPDX-License-Identifier: Apache-2.0

use std::collections::HashMap;
use std::sync::Arc;

use fluss::client::{FlussAdmin, FlussTable};
use fluss::error::Error as FlussError;
use fluss::metadata::{TableBucket, TablePath};
use fluss::rpc::message::OffsetSpec;
use serde_json::json;

use crate::Session;
use crate::cli::{Cluster, Command, Group, Target};
use crate::error::{Error, Result};
use crate::output::Output;

/// The visible log interval [earliest, end) for one bucket.
struct BucketRange {
    bucket: TableBucket,
    earliest: i64,
    end: i64,
}

struct BucketRanges<'a> {
    table: FlussTable<'a>,
    ranges: Vec<BucketRange>,
    admin: Arc<FlussAdmin>,
    partition: Option<String>,
}

async fn list_offsets(
    admin: &FlussAdmin,
    path: &TablePath,
    partition: Option<&str>,
    bucket_ids: &[i32],
    spec: OffsetSpec,
) -> Result<HashMap<i32, i64>> {
    Ok(match partition {
        Some(name) => {
            admin
                .list_partition_offsets(path, name, bucket_ids, spec)
                .await?
        }
        None => admin.list_offsets(path, bucket_ids, spec).await?,
    })
}

fn offset_for(offsets: &HashMap<i32, i64>, bucket_id: i32) -> Result<i64> {
    offsets
        .get(&bucket_id)
        .copied()
        .ok_or_else(|| Error::Command(format!("Missing offset for bucket {bucket_id}")))
}

impl BucketRange {
    fn from_offsets(
        bucket: TableBucket,
        earliest: &HashMap<i32, i64>,
        latest: &HashMap<i32, i64>,
    ) -> Result<Self> {
        let id = bucket.bucket_id();
        Ok(Self {
            bucket,
            earliest: offset_for(earliest, id)?,
            end: offset_for(latest, id)?,
        })
    }
}

impl BucketRanges<'_> {
    async fn at(&self, millis: i64) -> Result<HashMap<i32, i64>> {
        let ids: Vec<_> = self.ranges.iter().map(|r| r.bucket.bucket_id()).collect();
        list_offsets(
            &self.admin,
            self.table.table_path(),
            self.partition.as_deref(),
            &ids,
            OffsetSpec::Timestamp(millis),
        )
        .await
    }
}

fn progress(earliest: i64, end: i64, committed: Option<i64>) -> (Option<i64>, &'static str) {
    match committed {
        None => (None, "NO COMMIT"),
        Some(c) if c < earliest || c > end => (None, "OUT OF RANGE"),
        Some(c) if c == end => (Some(0), "CAUGHT UP"),
        Some(c) => (Some(end - c), "BEHIND"),
    }
}

impl Session {
    async fn bucket_ranges(&self, target: Target) -> Result<BucketRanges<'_>> {
        let path = self.table_path(&target.table)?;
        let conn = self.connection().await?;
        let table = conn.get_table(&path).await?;
        let admin = conn.get_admin_with_request_timeout(self.timeout)?;
        let info = table.get_table_info();
        let (partition_id, bucket_count) = match (info.is_partitioned(), &target.partition) {
            (true, Some(name)) => {
                let part = admin
                    .list_partition_infos(&path)
                    .await?
                    .into_iter()
                    .find(|p| p.get_partition_name() == *name)
                    .ok_or_else(|| {
                        FlussError::partition_not_exist(format!(
                            "Partition '{name}' not found for table '{path}'"
                        ))
                    })?;
                (Some(part.get_partition_id()), part.get_bucket_count())
            }
            (true, None) => return Err(Error::Usage("Choose a partition with --partition".into())),
            (false, Some(_)) => return Err(Error::Usage(format!("{path} is not partitioned"))),
            (false, None) => (None, info.get_num_buckets()),
        };
        let bucket_ids: Vec<_> = (0..bucket_count).collect();
        let table_id = info.get_table_id();
        let partition = target.partition;
        let fetch = |spec| list_offsets(&admin, &path, partition.as_deref(), &bucket_ids, spec);
        let earliest = fetch(OffsetSpec::Earliest).await?;
        let latest = fetch(OffsetSpec::Latest).await?;
        if table.metadata().get_cluster().get_table_id(&path) != Some(table_id) {
            return Err(Error::Command(format!(
                "{path} changed while fetching offsets. Run the command again."
            )));
        }
        let ranges = bucket_ids
            .into_iter()
            .map(|id| {
                let bucket = TableBucket::new_with_partition(table_id, partition_id, id);
                BucketRange::from_offsets(bucket, &earliest, &latest)
            })
            .collect::<Result<_>>()?;
        Ok(BucketRanges {
            table,
            admin,
            ranges,
            partition,
        })
    }

    pub async fn admin(&self, cmd: Command, out: &mut Output) -> Result<()> {
        match cmd {
            Command::Databases => {
                let mut databases = self
                    .connection()
                    .await?
                    .get_admin()?
                    .list_databases()
                    .await?;
                databases.sort_unstable();
                out.table(
                    ["database"],
                    databases.into_iter().map(|name| [json!(name)]),
                )
            }
            Command::Tables => {
                let admin = self.connection().await?.get_admin()?;
                let mut tables = admin.list_tables(&self.current_database()).await?;
                tables.sort_unstable();
                out.table(["table"], tables.into_iter().map(|name| [json!(name)]))
            }
            Command::Cluster(Cluster::Nodes) => {
                let mut nodes = self
                    .connection()
                    .await?
                    .get_admin()?
                    .get_server_nodes()
                    .await?;
                nodes.sort_by_key(|node| (node.server_type().to_type_id(), node.id()));
                out.table(
                    ["id", "role", "address"],
                    nodes.iter().map(|n| {
                        [
                            json!(n.id()),
                            json!(n.server_type().to_string()),
                            json!(n.url()),
                        ]
                    }),
                )
            }
            Command::Cluster(Cluster::Health) => {
                let h = self
                    .connection()
                    .await?
                    .get_admin()?
                    .get_cluster_health()
                    .await?;
                out.table(
                    ["status", "replicas", "in_sync", "leaders", "active_leaders"],
                    [[
                        json!(format!("{:?}", h.status).to_uppercase()),
                        json!(h.num_replicas),
                        json!(h.in_sync_replicas),
                        json!(h.num_leader_replicas),
                        json!(h.active_leader_replicas),
                    ]],
                )
            }
            Command::Buckets { target, at } => {
                let bounds = self.bucket_ranges(target).await?;
                let cluster = bounds.table.metadata().get_cluster();
                let mut headers = vec!["bucket", "leader", "earliest", "end"];
                let offsets = if let Some(time) = at {
                    headers.push("offset");
                    Some(bounds.at(time.as_millisecond()).await?)
                } else {
                    None
                };

                let mut rows = Vec::with_capacity(bounds.ranges.len());
                for range in &bounds.ranges {
                    let bucket_id = range.bucket.bucket_id();
                    let leader = cluster.leader_for(&range.bucket).map(|node| node.id());
                    let mut row = vec![
                        json!(bucket_id),
                        json!(leader),
                        json!(range.earliest),
                        json!(range.end),
                    ];
                    if let Some(offsets) = &offsets {
                        row.push(json!(offset_for(offsets, bucket_id)?));
                    }
                    rows.push(row);
                }
                out.table(headers, rows)
            }
            Command::Group(Group::List) => {
                let groups = self
                    .connection()
                    .await?
                    .get_admin()?
                    .list_consumer_groups()
                    .await?;
                out.table(["group"], groups.into_iter().map(|g| [json!(g)]))
            }
            Command::Group(Group::Describe {
                group,
                table,
                partition,
            }) => {
                let bounds = self.bucket_ranges(Target { table, partition }).await?;
                let buckets: Vec<_> = bounds.ranges.iter().map(|r| r.bucket.clone()).collect();
                let offsets = bounds.admin.get_consumer_offsets(&group, &buckets).await?;
                let rows = bounds.ranges.iter().map(|range| {
                    let committed = offsets
                        .get(&range.bucket)
                        .and_then(Option::as_ref)
                        .map(|v| v.offset);
                    let (lag, status) = progress(range.earliest, range.end, committed);
                    [
                        json!(range.bucket.bucket_id()),
                        json!(committed),
                        json!(range.end),
                        json!(lag),
                        json!(status),
                    ]
                });
                out.table(["bucket", "committed", "end", "lag", "state"], rows)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use fluss::metadata::TableBucket;

    use super::{BucketRange, progress};

    #[test]
    fn range_requires_both_offsets_for_the_selected_bucket() {
        let bucket = TableBucket::new_with_partition(42, Some(5), 7);
        let earliest = HashMap::from([(0, 0), (7, 3)]);
        let mut latest = HashMap::from([(7, 6), (0, 9)]);
        let range = BucketRange::from_offsets(bucket.clone(), &earliest, &latest).unwrap();
        assert_eq!((range.earliest, range.end), (3, 6));

        latest.remove(&7);
        assert!(BucketRange::from_offsets(bucket, &earliest, &latest).is_err());
    }

    #[test]
    fn lag_only_exists_for_retained_next_offsets() {
        for (commit, expected) in [
            (None, None),
            (Some(839), None),
            (Some(840), Some(3)),
            (Some(841), Some(2)),
            (Some(843), Some(0)),
            (Some(844), None),
        ] {
            assert_eq!(progress(840, 843, commit).0, expected, "commit {commit:?}");
        }
    }
}
