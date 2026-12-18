//! Limit groups (`ccontrol.limit_groups`) and the netblocks assigned to them (`ccontrol.limit_netblocks`).

use std::sync::Arc;

use rustworld_util::ip::Cidr;

use super::{LimitGroup, Netblock, NewLimitGroup, Result, Store, StoreError, sort_netblocks};

impl Store {
    /// Every limit group, ordered by id.
    pub fn limit_groups(&self) -> impl Iterator<Item = &LimitGroup> {
        self.cache.limit_groups.values()
    }

    /// The limit group named exactly `name`.
    pub fn limit_group_by_name(&self, name: &str) -> Option<&LimitGroup> {
        self.cache.limit_groups.values().find(|g| g.name == name)
    }

    /// Every netblock, longest prefix first: the first block that contains an address is its best match.
    pub fn netblocks(&self) -> &[Netblock] {
        &self.cache.netblocks
    }

    /// Creates a limit group. A taken name is `Exists`, an out-of-range value `Invalid`.
    pub async fn add_limit_group(&mut self, g: &NewLimitGroup) -> Result<LimitGroup> {
        let group: LimitGroup = sqlx::query_as(concat!(
            "INSERT INTO ccontrol.limit_groups (name, email, clone_cidr_v4, clone_cidr_v6, max_clones, max_ident, ",
            "force_count, gline_unidented, active, no_gline, is_group, added_by, added_at) ",
            "VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, ",
            ts!(13),
            ") RETURNING ",
            group_cols!()
        ))
        .bind(&g.name)
        .bind(&g.email)
        .bind(g.clone_cidr_v4)
        .bind(g.clone_cidr_v6)
        .bind(g.max_clones)
        .bind(g.max_ident)
        .bind(g.force_count)
        .bind(g.gline_unidented)
        .bind(g.active)
        .bind(g.no_gline)
        .bind(g.is_group)
        .bind(&g.added_by)
        .bind(g.added_at)
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .limit_groups
            .insert(group.id, group.clone());
        Ok(group)
    }

    /// Writes every changeable field of `g` (all but `id`, `added_by` and `added_at`) to the group with its id;
    /// `NotFound` when there is none.
    pub async fn update_limit_group(&mut self, g: &LimitGroup) -> Result<LimitGroup> {
        let group: LimitGroup = sqlx::query_as(concat!(
            "UPDATE ccontrol.limit_groups SET name = $2, email = $3, clone_cidr_v4 = $4, clone_cidr_v6 = $5, ",
            "max_clones = $6, max_ident = $7, force_count = $8, gline_unidented = $9, active = $10, ",
            "no_gline = $11, is_group = $12, modified_by = $13, modified_at = ",
            ts!(14),
            " WHERE id = $1 RETURNING ",
            group_cols!()
        ))
        .bind(g.id)
        .bind(&g.name)
        .bind(&g.email)
        .bind(g.clone_cidr_v4)
        .bind(g.clone_cidr_v6)
        .bind(g.max_clones)
        .bind(g.max_ident)
        .bind(g.force_count)
        .bind(g.gline_unidented)
        .bind(g.active)
        .bind(g.no_gline)
        .bind(g.is_group)
        .bind(&g.modified_by)
        .bind(g.modified_at)
        .fetch_one(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache)
            .limit_groups
            .insert(group.id, group.clone());
        Ok(group)
    }

    /// Removes the limit group named exactly `name` and, by cascade, its netblocks.
    pub async fn remove_limit_group(&mut self, name: &str) -> Result<()> {
        let id: i32 =
            sqlx::query_scalar("DELETE FROM ccontrol.limit_groups WHERE name = $1 RETURNING id")
                .bind(name)
                .fetch_one(&self.pool)
                .await?;
        Arc::make_mut(&mut self.cache).limit_groups.remove(&id);
        Arc::make_mut(&mut self.cache)
            .netblocks
            .retain(|n| n.group_id != id);
        Ok(())
    }

    /// Adds a netblock to its group. A block the group holds already is `Exists`, an unknown group `NotFound`; a block
    /// other groups hold may be added (the groups then share it).
    pub async fn add_netblock(&mut self, nb: &Netblock) -> Result<()> {
        sqlx::query(concat!(
            "INSERT INTO ccontrol.limit_netblocks (cidr, group_id, added_by, added_at) ",
            "VALUES ($1::cidr, $2, $3, ",
            ts!(4),
            ")"
        ))
        .bind(nb.cidr.to_string())
        .bind(nb.group_id)
        .bind(&nb.added_by)
        .bind(nb.added_at)
        .execute(&self.pool)
        .await?;
        Arc::make_mut(&mut self.cache).netblocks.push(nb.clone());
        sort_netblocks(&mut Arc::make_mut(&mut self.cache).netblocks);
        Ok(())
    }

    /// Removes the netblock `cidr` from the group `group_id`; `NotFound` when that group does not hold it. Other groups
    /// holding the same block keep it.
    pub async fn remove_netblock(&mut self, cidr: &Cidr, group_id: i32) -> Result<()> {
        let done = sqlx::query(
            "DELETE FROM ccontrol.limit_netblocks WHERE cidr = $1::cidr AND group_id = $2",
        )
        .bind(cidr.to_string())
        .bind(group_id)
        .execute(&self.pool)
        .await?;
        if done.rows_affected() == 0 {
            return Err(StoreError::NotFound);
        }
        Arc::make_mut(&mut self.cache)
            .netblocks
            .retain(|n| !(n.cidr == *cidr && n.group_id == group_id));
        Ok(())
    }
}
