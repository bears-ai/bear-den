//! Atomic conversation-owned web grants, reusable inside an output-authority transaction.
use super::{
    BearId, DenError, HatAccessGrant, HatId, HttpsHost, PgPool, ToolActionKey, UserId, Uuid,
    DEN_WEB_FETCH,
};
use sqlx::{Acquire, PgConnection};

fn require_future_job_audience(confirmed: bool) -> Result<(), DenError> {
    if !confirmed {
        return Err(DenError::ValidationError(
            "confirm this grant also applies to future eligible Job runs wearing the hat".into(),
        ));
    }
    Ok(())
}

/// Resolve the authenticated Bear-admin's active conversation and persist both grants atomically.
pub async fn grant_web_fetch_host_for_own_conversation(
    pool: &PgPool,
    bear_id: BearId,
    conversation_id: Uuid,
    actor: UserId,
    raw_url: &str,
    confirm_future_job_audience: bool,
) -> Result<HatId, DenError> {
    require_future_job_audience(confirm_future_job_audience)?;
    let host = HttpsHost::from_https_url(raw_url)?;
    let mut connection = pool.acquire().await?;
    grant_web_fetch_host_for_own_conversation_on(
        &mut connection,
        bear_id,
        conversation_id,
        actor,
        &host,
        confirm_future_job_audience,
    )
    .await
}

/// Uses only the supplied connection. A savepoint keeps the tool/host pair atomic
/// without committing an enclosing personal-output authority transaction.
pub async fn grant_web_fetch_host_for_own_conversation_on(
    connection: &mut PgConnection,
    bear_id: BearId,
    conversation_id: Uuid,
    actor: UserId,
    host: &HttpsHost,
    confirm_future_job_audience: bool,
) -> Result<HatId, DenError> {
    require_future_job_audience(confirm_future_job_audience)?;
    let host = HatAccessGrant::HttpsHost(host.clone());
    let tool = HatAccessGrant::ToolForHat(ToolActionKey::from_provider_name(DEN_WEB_FETCH)?);
    let mut tx = (&mut *connection).begin().await?;
    let hat_id = sqlx::query_scalar!(
        "SELECT h.id FROM conversations c
         JOIN bear_hats h ON h.id = c.hat_id AND h.bear_id = c.bear_id
         JOIN user_bear ub ON ub.bear_id = c.bear_id AND ub.user_id = $3
         WHERE c.bear_id = $1 AND c.id = $2 AND c.status = 'active'
           AND c.created_by_user_id = $3
           AND lower(btrim(coalesce(ub.role, ''))) = $4
         FOR UPDATE OF c, h, ub",
        bear_id.as_uuid(),
        conversation_id,
        actor.get(),
        crate::bears::db::BEAR_ROLE_ADMIN,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        DenError::Authorization(
            "current conversation owner and Bear-admin hat manager are required".into(),
        )
    })?;
    for grant in [&tool, &host] {
        let (kind, action_key, target_kind, target_value) = grant.storage();
        sqlx::query!(
            "INSERT INTO bear_hat_access_grants
                (bear_id, hat_id, kind, action_key, target_kind, target_value, created_by_user_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (bear_id, hat_id, kind, action_key, target_kind, target_value)
               WHERE revoked_at IS NULL DO NOTHING",
            bear_id.as_uuid(),
            hat_id,
            kind,
            action_key,
            target_kind,
            target_value,
            actor.get(),
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(HatId::new(hat_id))
}
