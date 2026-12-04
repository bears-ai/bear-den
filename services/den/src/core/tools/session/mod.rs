use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::{
    config::Config,
    core::tools::{context::DenToolContext, workflow},
    errors::CustomError,
};
use den_core::tools::{
    arguments::PrepareRustDependenciesArguments,
    constants::{
        DEN_DOCKET_ENTRY_APPEND, DEN_DOCKET_ENTRY_LIST, DEN_DOCKET_ENTRY_PROMOTE, DEN_JOB_ARCHIVE,
        DEN_JOB_CANCEL, DEN_JOB_CANCEL_RUN, DEN_JOB_CREATE, DEN_JOB_EVALUATE_CRITERION,
        DEN_JOB_EXECUTE, DEN_JOB_FIND, DEN_JOB_GET, DEN_JOB_LIST, DEN_JOB_RECONCILE,
        DEN_JOB_SETTLE_TASK, DEN_JOB_UPDATE, DEN_RUNTIME_DIAGNOSTICS_LIST, DEN_TASK_CREATE,
        DEN_TASK_FIND, DEN_TASK_LIST, DEN_TASK_LISTS_GET_STATUS, DEN_TASK_LISTS_LIST,
        DEN_TASK_LISTS_REQUEST_HANDOFF, DEN_TASK_LISTS_UPDATE, DEN_TASK_LIST_CHECKOUT,
        DEN_TASK_LIST_SYNC, DEN_TASK_SELECT, DEN_TASK_UPDATE, DEN_TASK_UPDATE_CURRENT_STATUS,
        DEN_WORK_CATALOG, DEN_WORK_DISPATCH, DEN_WORK_PREPARE_RUST_DEPENDENCIES,
        DEN_WORK_RUN_CANCEL, DEN_WORK_RUN_FIND, DEN_WORK_RUN_GET, DEN_WORK_RUN_LIST,
        DEN_WORK_RUN_RESOLVE_STALLED, DEN_WORK_SURFACE_CONFIRM,
    },
};
use den_core::TurnExecutionOrigin;
use den_docket::{DocketService, PgDocketService, TaskListHandoffRequest};
use den_memory::MemoryStoreManager;
use den_service::bears::hats::memory_binding::ResolvedMemoryBinding;
use den_service::conversation::persistence as conversation_persistence;

// The per-call context value now lives in `den-tools` (it is data, not a
// capability), so tool executors can move there. Re-exported here so existing
// `core::tools::session::DenToolInvocationContext` paths and the ~17 in-`den`
// construction sites keep resolving unchanged.
pub use den_core::tools::context::DenToolInvocationContext;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskListHandoffArguments {
    #[serde(default)]
    item_ids: Vec<String>,
    requested_outcome: String,
}

pub async fn invoke_den_tool_for_origin(
    pool: &PgPool,
    config: &Config,
    stores: &MemoryStoreManager,
    tool_name: &str,
    arguments: Value,
    context: DenToolInvocationContext,
    origin: TurnExecutionOrigin,
    governance: den_core::Governance,
) -> Result<Value, CustomError> {
    invoke_den_tool_for_origin_with_memory_authority(
        pool, config, stores, tool_name, arguments, context, origin, governance, None,
    )
    .await
}

pub(crate) async fn invoke_den_tool_for_origin_with_memory_authority(
    pool: &PgPool,
    config: &Config,
    stores: &MemoryStoreManager,
    tool_name: &str,
    arguments: Value,
    context: DenToolInvocationContext,
    origin: TurnExecutionOrigin,
    governance: den_core::Governance,
    memory_authority: Option<den_service::personal_memory::PersonalOutputAuthority>,
) -> Result<Value, CustomError> {
    if den_core::tools::descriptor::builtin_den_tool_descriptor_for_provider_name(tool_name)
        .is_some_and(|descriptor| {
            descriptor.name == den_core::tools::constants::DEN_REPOSITORY_HEAD
        })
    {
        let ctx = DenToolContext::new(pool, config, stores).with_memory_authority(memory_authority);
        return den_core::tools::dispatch::invoke_den_tool_for_origin(
            &ctx, tool_name, arguments, context, origin, governance,
        )
        .await
        .map_err(CustomError::from);
    }
    origin.require_ordinary_session()?;
    reject_closed_freeform_task_definition(tool_name, &context)?;
    reject_immutable_focused_task_definition(tool_name, &context)?;
    let ctx = DenToolContext::new(pool, config, stores).with_memory_authority(memory_authority);
    let tool_name =
        den_core::tools::aliases::canonical_builtin_den_tool(tool_name).unwrap_or(tool_name);
    match den_core::tools::preflight::prevalidate_tool_arguments(tool_name, &arguments, &context)? {
        den_core::tools::preflight::ToolPreflight::Proceed => {}
        den_core::tools::preflight::ToolPreflight::Warning(warning) => {
            return Ok(den_core::tools::preflight::tool_warning_payload(
                tool_name, warning,
            ));
        }
    }
    den_core::tools::dispatch::authorize_den_tool_for_origin(&ctx, tool_name, &context, origin)
        .await
        .map_err(CustomError::from)?;
    if tool_name == DEN_WORK_PREPARE_RUST_DEPENDENCIES {
        let arguments: PrepareRustDependenciesArguments = serde_json::from_value(arguments)
            .map_err(|error| CustomError::ValidationError(error.to_string()))?;
        tracing::info!(
            audit_event = "rust_dependency_preparation",
            stage = "authorize",
            outcome = "started",
            bear_id = %context.bear_id,
            conversation_id = %context.conversation_id,
            session_id = %context.session_id,
            work_run_id = ?context.work_run_id,
            manifest_path = %arguments.manifest_path,
            package = %arguments.package,
            resolution = ?arguments.resolution,
            preparation = ?arguments.preparation,
            "Rust dependency preparation broker invocation"
        );
        let report_request = serde_json::json!({
            "manifest_path": arguments.manifest_path.clone(),
            "package": arguments.package.clone(),
            "resolution": arguments.resolution.clone(),
            "preparation": arguments.preparation.clone(),
        });
        let runner = SandboxRustDependencyPreparationRunner {
            pool,
            config,
            bear_id: context.bear_id,
        };
        let result = den_service::rust_dependencies::execute_prepare_rust_dependencies(
            &runner, &context, arguments,
        )
        .await;
        match &result {
            Ok(result) => tracing::info!(
                audit_event = "rust_dependency_preparation",
                stage = %result.stage,
                outcome = %result.status,
                code = %result.code,
                retryable = result.retryable,
                lockfile_changed = result.lockfile_changed,
                bear_id = %context.bear_id,
                conversation_id = %context.conversation_id,
                session_id = %context.session_id,
                work_run_id = ?context.work_run_id,
                "Rust dependency preparation broker completed"
            ),
            Err(error) => tracing::warn!(
                audit_event = "rust_dependency_preparation",
                stage = "dispatch",
                outcome = "error",
                error = %error,
                bear_id = %context.bear_id,
                conversation_id = %context.conversation_id,
                session_id = %context.session_id,
                work_run_id = ?context.work_run_id,
                "Rust dependency preparation broker failed"
            ),
        }
        if let (Some(work_run_id), Ok(result)) = (context.work_run_id, result.as_ref()) {
            den_docket::work_runs::record_work_run_dependency_preparation(
                pool,
                work_run_id,
                context.bear_id,
                &serde_json::json!({
                    "status": result.status,
                    "code": result.code,
                    "stage": result.stage,
                    "retryable": result.retryable,
                    "content": result.content,
                    "lockfile_changed": result.lockfile_changed,
                    "manifest_path": report_request["manifest_path"],
                    "package": report_request["package"],
                    "resolution": report_request["resolution"],
                    "preparation": report_request["preparation"],
                }),
            )
            .await
            .map_err(CustomError::from)?;
        }
        return result
            .map(|result| {
                serde_json::to_value(result).expect("Rust dependency result is serializable")
            })
            .map_err(CustomError::from);
    }

    if tool_name == DEN_TASK_LISTS_REQUEST_HANDOFF {
        let args: TaskListHandoffArguments = serde_json::from_value(arguments)
            .map_err(|error| CustomError::ValidationError(error.to_string()))?;
        let role = den_core::EffectivePolicy::compile_for_origin(origin, governance).context_label;
        let session_anchor_id = workflow::resolve_task_session_anchor_id(pool, &context, None)
            .await?
            .ok_or_else(|| {
                CustomError::ValidationError(
                    "request_task_list_handoff needs the current client session".to_string(),
                )
            })?;
        let task_list = workflow::session_anchored_task_list_projection(
            pool,
            &context,
            role,
            session_anchor_id,
        )
        .await?
        .ok_or_else(|| {
            CustomError::ValidationError(
                "request_task_list_handoff found no current task list for this session".to_string(),
            )
        })?;
        if let Some(item_id) = args.item_ids.iter().find(|item_id| {
            !task_list
                .items
                .iter()
                .any(|item| item.id.as_str() == item_id.as_str())
        }) {
            return Err(CustomError::ValidationError(format!(
                "request_task_list_handoff item_id {item_id} is not in the current task list"
            )));
        }
        let request = TaskListHandoffRequest {
            title: task_list.title.clone(),
            summary: task_list.summary.clone(),
            task_list,
            item_ids: args.item_ids,
            requested_outcome: args.requested_outcome,
        };
        return serde_json::to_value(
            PgDocketService::from_pool(pool)
                .request_task_list_handoff(request)
                .await
                .map_err(CustomError::from)?,
        )
        .map_err(|error| CustomError::System(error.to_string()));
    }

    if workflow::is_workflow_tool(tool_name) {
        return invoke_workflow_tool(
            pool, config, stores, tool_name, arguments, &context, origin, governance,
        )
        .await;
    }

    if crate::core::tools::cabinet_tools::is_cabinet_tool(tool_name) {
        let authority =
            crate::core::tools::cabinet_tools::CabinetToolAuthority { origin, governance };
        let media = den_web::core::s3::MediaStore::new(config);
        let byte_reader = media
            .as_ref()
            .map(|media| media as &dyn den_service::artifacts::bytes::ArtifactByteReader);
        let result = crate::core::tools::cabinet_tools::invoke_cabinet_tool(
            pool,
            tool_name,
            arguments,
            &context,
            authority,
            byte_reader,
        )
        .await?;
        if tool_name == den_core::tools::constants::DEN_CABINET_READ {
            // Do not deliver file/page data after a source revocation during I/O.
            den_core::tools::dispatch::authorize_den_tool_for_origin(
                &ctx, tool_name, &context, origin,
            )
            .await
            .map_err(CustomError::from)?;
        }
        return Ok(result);
    }

    den_core::tools::dispatch::invoke_den_tool_for_origin(
        &ctx, tool_name, arguments, context, origin, governance,
    )
    .await
    .map_err(CustomError::from)
}

fn require_bounded_dependency_preparation(
    _binding: ResolvedMemoryBinding,
) -> Result<(), den_core::DenError> {
    Err(den_core::DenError::Authorization(
        "hosted Cargo preparation uses an unrestricted helper network; hat-bound Work must wait for a grant-enforced helper".into(),
    ))
}

#[cfg(test)]
mod dependency_preparation_policy_tests {
    use super::*;
    use den_core::ids::HatId;
    use den_memory::{scoped::MemoryReadGrant, MemorySource};
    use uuid::Uuid;

    #[test]
    fn hat_bound_cargo_helper_cannot_escape_its_network_policy() {
        let bound = ResolvedMemoryBinding::Bound(MemoryReadGrant::new(
            MemorySource::WorkRun(Uuid::new_v4()),
            Some(HatId::new(Uuid::new_v4())),
        ));
        assert!(matches!(
            require_bounded_dependency_preparation(bound),
            Err(den_core::DenError::Authorization(_))
        ));
    }
}

/// Den-owned bridge from an authorized work run to its active sandbox provider.
struct SandboxRustDependencyPreparationRunner<'a> {
    pool: &'a PgPool,
    config: &'a Config,
    bear_id: uuid::Uuid,
}

impl den_service::rust_dependencies::RustDependencyPreparationRunner
    for SandboxRustDependencyPreparationRunner<'_>
{
    async fn prepare_rust_dependencies(
        &self,
        request: den_service::rust_dependencies::PrepareRustDependenciesRequest,
    ) -> Result<den_service::rust_dependencies::PrepareRustDependenciesResult, den_core::DenError>
    {
        let run = den_docket::work_runs::get_work_run(self.pool, request.work_run_id)
            .await
            .map_err(|error| den_core::DenError::System(error.to_string()))?
            .filter(|run| run.bear_id == self.bear_id)
            .ok_or_else(|| {
                den_core::DenError::Authorization(
                    "work run is not authorized for this invocation".to_string(),
                )
            })?;
        let binding = den_service::bears::hats::memory_binding::for_work_run(
            self.pool,
            den_core::ids::BearId::new(self.bear_id),
            run.id,
        )
        .await?;
        require_bounded_dependency_preparation(binding)?;
        let sandbox_id = run.sandbox_id.ok_or_else(|| {
            den_core::DenError::ValidationError("work run has no active sandbox".to_string())
        })?;
        let url = self
            .config
            .sandbox_server_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .ok_or_else(|| {
                den_core::DenError::System("sandbox provider is not configured".to_string())
            })?;
        let client = den_sandbox::SandboxClient::new(url, &self.config.sandbox_server_token);
        let response = client
            .prepare_rust_dependencies(
                &sandbox_id,
                &den_sandbox::protocol::PrepareRustDependenciesRequest {
                    manifest_path: request.manifest_path,
                    package: request.package,
                    resolution: match request.resolution {
                        den_core::tools::arguments::RustDependencyResolution::Locked => {
                            den_sandbox::protocol::RustDependencyResolution::Locked
                        }
                        den_core::tools::arguments::RustDependencyResolution::UpdateLockfile => {
                            den_sandbox::protocol::RustDependencyResolution::UpdateLockfile
                        }
                    },
                    preparation: match request.preparation {
                        den_core::tools::arguments::RustDependencyPreparation::Check => {
                            den_sandbox::protocol::RustDependencyPreparation::Check
                        }
                        den_core::tools::arguments::RustDependencyPreparation::TestNoRun => {
                            den_sandbox::protocol::RustDependencyPreparation::TestNoRun
                        }
                    },
                },
            )
            .await
            .map_err(|error| den_core::DenError::System(error.to_string()))?;
        Ok(
            den_service::rust_dependencies::PrepareRustDependenciesResult {
                status: response.status,
                code: response.code,
                stage: response.stage,
                retryable: response.retryable,
                content: response.content,
                lockfile_changed: response.lockfile_changed,
            },
        )
    }
}

async fn invoke_workflow_tool(
    pool: &PgPool,
    config: &Config,
    stores: &MemoryStoreManager,
    tool_name: &str,
    arguments: Value,
    context: &DenToolInvocationContext,
    origin: TurnExecutionOrigin,
    governance: den_core::Governance,
) -> Result<Value, CustomError> {
    reject_closed_freeform_task_definition(tool_name, context)?;
    reject_immutable_focused_task_definition(tool_name, context)?;

    let role = den_core::EffectivePolicy::compile_for_origin(origin, governance).context_label;
    let authority = workflow::WorkflowAuthority { origin, governance };
    let value = match tool_name {
        DEN_TASK_LISTS_LIST => {
            workflow::list_task_lists(
                pool,
                config,
                stores,
                context,
                role,
                arguments,
                crate::core::tools::activity_payloads::activity_payload,
                crate::core::tools::activity_payloads::plan_mode_workplan_payload,
            )
            .await?
        }
        DEN_TASK_LISTS_GET_STATUS => {
            workflow::get_task_list_status(
                pool,
                context,
                role,
                arguments,
                crate::core::tools::activity_payloads::activity_payload,
            )
            .await?
        }
        DEN_TASK_LISTS_UPDATE => {
            workflow::update_task_list(
                pool,
                context,
                authority,
                arguments,
                crate::core::tools::activity_payloads::activity_payload,
            )
            .await?
        }
        DEN_JOB_CREATE => {
            workflow::create_job(pool, config, stores, context, role, authority, arguments).await?
        }
        DEN_JOB_LIST => workflow::list_jobs(pool, config, context, arguments).await?,
        DEN_JOB_GET => workflow::get_job(pool, context, arguments).await?,
        DEN_JOB_FIND => workflow::find_job(pool, context, arguments).await?,
        DEN_JOB_UPDATE => workflow::update_job(pool, context, role, arguments).await?,
        DEN_JOB_CANCEL => {
            workflow::set_job_lifecycle(
                pool,
                context,
                role,
                arguments,
                den_docket::DocketJobStatus::Cancelled,
            )
            .await?
        }
        DEN_JOB_CANCEL_RUN => workflow::cancel_job_run(pool, context, authority, arguments).await?,
        DEN_JOB_ARCHIVE => {
            workflow::set_job_lifecycle(
                pool,
                context,
                role,
                arguments,
                den_docket::DocketJobStatus::Archived,
            )
            .await?
        }
        DEN_JOB_EXECUTE => workflow::execute_job(pool, context, role, authority, arguments).await?,
        DEN_JOB_RECONCILE => {
            workflow::reconcile_job_execution(pool, context, role, authority, arguments).await?
        }
        DEN_JOB_SETTLE_TASK => {
            workflow::settle_execution_task(pool, context, role, arguments).await?
        }
        DEN_JOB_EVALUATE_CRITERION => {
            workflow::evaluate_criterion(pool, context, role, arguments).await?
        }
        DEN_TASK_CREATE => workflow::create_task(pool, context, role, authority, arguments).await?,
        DEN_TASK_LIST => workflow::list_tasks(pool, config, context, authority, arguments).await?,
        DEN_TASK_FIND => workflow::find_task(pool, context, arguments).await?,
        DEN_TASK_UPDATE => workflow::update_task(pool, context, role, arguments).await?,
        DEN_TASK_SELECT => {
            workflow::select_current_task(pool, context, authority, arguments).await?
        }
        DEN_TASK_UPDATE_CURRENT_STATUS => {
            workflow::update_current_task_status(pool, context, role, arguments).await?
        }
        DEN_RUNTIME_DIAGNOSTICS_LIST => {
            workflow::list_runtime_diagnostics(pool, context, arguments).await?
        }
        DEN_DOCKET_ENTRY_APPEND => {
            workflow::append_docket_entry(pool, context, role, authority, arguments).await?
        }
        DEN_DOCKET_ENTRY_PROMOTE => {
            workflow::promote_docket_entry(pool, context, role, arguments).await?
        }
        DEN_DOCKET_ENTRY_LIST => workflow::list_docket_entries(pool, context, arguments).await?,
        DEN_TASK_LIST_SYNC => workflow::sync_task_list(pool, context, arguments).await?,
        DEN_TASK_LIST_CHECKOUT => {
            workflow::checkout_task_list(pool, context, role, authority, arguments).await?
        }
        DEN_WORK_DISPATCH => {
            workflow::dispatch_work(pool, config, context, authority, arguments).await?
        }
        DEN_WORK_RUN_LIST => workflow::list_work_runs(pool, config, context, arguments).await?,
        DEN_WORK_RUN_GET => workflow::get_work_run(pool, context, arguments).await?,
        DEN_WORK_RUN_FIND => workflow::find_work_run(pool, config, context, arguments).await?,
        DEN_WORK_RUN_CANCEL => {
            workflow::cancel_work_run(pool, context, role, authority, arguments).await?
        }
        DEN_WORK_RUN_RESOLVE_STALLED => {
            workflow::resolve_stalled_work_run(pool, context, role, authority, arguments).await?
        }
        DEN_WORK_CATALOG => workflow::get_work_catalog(pool, config, context, arguments).await?,
        DEN_WORK_SURFACE_CONFIRM => {
            workflow::confirm_work_surface(pool, context, authority, arguments).await?
        }
        _ => {
            return Err(CustomError::NotFound(format!(
                "unknown workflow tool: {tool_name}"
            )));
        }
    };

    Ok(value)
}

fn reject_closed_freeform_task_definition(
    tool_name: &str,
    context: &DenToolInvocationContext,
) -> Result<(), CustomError> {
    if closed_freeform_disallows_task_definition(tool_name, context.runtime.as_ref()) {
        return Err(CustomError::ValidationError(
            "task definition tools are unavailable in closed freeform orientation; focus or orient to a task before defining durable work"
                .to_string(),
        ));
    }

    Ok(())
}

fn reject_immutable_focused_task_definition(
    tool_name: &str,
    context: &DenToolInvocationContext,
) -> Result<(), CustomError> {
    if immutable_focused_disallows_task_definition(tool_name, context.runtime.as_ref()) {
        return Err(CustomError::ValidationError(
            "task definition tools are unavailable in immutable focused orientation; use status/result tools or switch to mutable focused work before changing task definitions"
                .to_string(),
        ));
    }

    Ok(())
}

fn task_definition_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        DEN_JOB_CREATE | DEN_TASK_CREATE | DEN_TASK_UPDATE | DEN_TASK_LIST_SYNC
    )
}

fn closed_freeform_disallows_task_definition(tool_name: &str, runtime: Option<&Value>) -> bool {
    if !task_definition_tool(tool_name) {
        return false;
    }

    let Some(orientation) = runtime.and_then(|runtime| runtime.get("objective_orientation")) else {
        return false;
    };

    orientation.get("kind").and_then(Value::as_str) == Some("freeform")
        && orientation
            .get("policy")
            .and_then(|policy| policy.get("may_define_task"))
            .and_then(Value::as_bool)
            == Some(false)
}

fn immutable_focused_disallows_task_definition(tool_name: &str, runtime: Option<&Value>) -> bool {
    if !task_definition_tool(tool_name) {
        return false;
    }

    let Some(orientation) = runtime.and_then(|runtime| runtime.get("objective_orientation")) else {
        return false;
    };

    orientation.get("kind").and_then(Value::as_str) == Some("focused")
        && orientation
            .get("job")
            .and_then(|job| job.get("mutable"))
            .and_then(Value::as_bool)
            == Some(false)
}

pub(crate) struct DenConversationTitleOps<'a> {
    pub(crate) pool: &'a PgPool,
}

impl den_core::tools::conversation::ConversationTitleOps for DenConversationTitleOps<'_> {
    async fn set_title(
        &self,
        bear_id: uuid::Uuid,
        conversation_id: &str,
        title: &str,
    ) -> Result<u64, crate::errors::DenError> {
        let synced_acp_sessions =
            conversation_persistence::set_conversation_title_and_sync_client_sessions(
                self.pool,
                bear_id,
                conversation_id,
                title,
            )
            .await?;
        for session in den_service::client_sessions::list_for_bear_conversation(
            self.pool,
            bear_id,
            conversation_id,
        )
        .await?
        {
            den_runtime::bearwire_events::append_ephemeral_bearwire_event(
                self.pool,
                &session.client_session_id,
                Some(bear_id),
                Some(session.user_id),
                "session_info_update",
                json!({
                    "title": title,
                    "updated_at": session
                        .conversation_title_updated_at
                        .unwrap_or(session.updated_at)
                        .to_string(),
                }),
            )
            .await?;
        }
        Ok(synced_acp_sessions)
    }
}

#[cfg(test)]
mod task_list_handoff_arguments_tests {
    use super::*;

    #[test]
    fn handoff_accepts_only_intent_and_optional_item_ids() {
        let args: TaskListHandoffArguments = serde_json::from_value(serde_json::json!({
            "requested_outcome": "review the current task list"
        }))
        .expect("minimal handoff request");
        assert!(args.item_ids.is_empty());

        let error = serde_json::from_value::<TaskListHandoffArguments>(serde_json::json!({
            "requested_outcome": "review",
            "visibility": "bear_visible"
        }))
        .expect_err("server-owned lifecycle fields must not be accepted")
        .to_string();
        assert!(error.contains("unknown field `visibility`"));
    }
}

#[cfg(test)]
mod native_session_routing_tests {
    use den_core::tools::{
        constants::DEN_TASK_FOCUS, descriptor::builtin_den_tool_descriptors_for_pair_acp_surface,
    };

    use super::*;

    #[test]
    fn every_pair_surface_tool_has_a_native_session_route() {
        for descriptor in builtin_den_tool_descriptors_for_pair_acp_surface() {
            let routed = workflow::is_workflow_tool(descriptor.name)
                || crate::core::tools::cabinet_tools::is_cabinet_tool(descriptor.name)
                || den_core::tools::dispatch::has_native_session_executor(descriptor.name)
                || descriptor.name == DEN_TASK_FOCUS
                || descriptor.name == DEN_TASK_LISTS_REQUEST_HANDOFF;
            assert!(
                routed,
                "Pair tool `{}` has no native session route",
                descriptor.name
            );
        }
    }
}

#[cfg(test)]
mod test;

#[cfg(test)]
mod orientation_policy_tests {
    use super::*;

    fn closed_freeform_runtime() -> Value {
        serde_json::json!({
            "objective_orientation": {
                "kind": "freeform",
                "policy": { "may_define_task": false }
            }
        })
    }

    fn focused_runtime(mutable: bool) -> Value {
        serde_json::json!({
            "objective_orientation": {
                "kind": "focused",
                "job": {
                    "job_id": "job-1",
                    "active_task_ref": null,
                    "mutable": mutable
                }
            }
        })
    }

    #[test]
    fn closed_freeform_rejects_task_definition_but_allows_status_updates() {
        let runtime = closed_freeform_runtime();

        assert!(closed_freeform_disallows_task_definition(
            DEN_TASK_CREATE,
            Some(&runtime)
        ));
        assert!(!closed_freeform_disallows_task_definition(
            DEN_TASK_UPDATE_CURRENT_STATUS,
            Some(&runtime)
        ));
    }

    #[test]
    fn immutable_focused_rejects_task_definition_but_allows_mutable_and_status_updates() {
        let immutable_runtime = focused_runtime(false);
        let mutable_runtime = focused_runtime(true);

        assert!(immutable_focused_disallows_task_definition(
            DEN_TASK_CREATE,
            Some(&immutable_runtime)
        ));
        assert!(!immutable_focused_disallows_task_definition(
            DEN_TASK_CREATE,
            Some(&mutable_runtime)
        ));
        assert!(!immutable_focused_disallows_task_definition(
            DEN_TASK_UPDATE_CURRENT_STATUS,
            Some(&immutable_runtime)
        ));
    }
}
