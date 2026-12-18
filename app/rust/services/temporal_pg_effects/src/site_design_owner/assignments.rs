use super::*;
use editorial_core::design_assignments::{
    Assignment, DesignAssignmentPatch, DesignQuery, DesignRevision, DesignView, Page,
};
use editorial_core::site_design::SiteDesignV2;
use operation_protocol::OperationRef;
use serde::Deserialize;

pub(crate) struct CommitDesignAssignments;

impl Operation for CommitDesignAssignments {
    type Input = DesignAssignmentPatch;
    type Output = DesignRevision;
    type Failure = Failure;

    fn contract() -> OperationContract {
        let mut op = contract(
            "design.site_spec.commit",
            "postgres_store",
            &[("input", "design.site_spec.patch")],
            ("output", "design.site_spec.assigned_revision"),
            Some("postgres.design.site_spec.commit_v2"),
        );
        op.reference = OperationRef {
            id: "design.site_spec.commit".into(),
            revision: 2,
        };
        op
    }
}

pub(crate) struct ResolveDesign;

impl Operation for ResolveDesign {
    type Input = DesignQuery;
    type Output = DesignView;
    type Failure = Failure;

    fn contract() -> OperationContract {
        contract(
            "design.site_spec.resolve",
            "postgres_store",
            &[("input", "design.site_spec.query")],
            ("output", "design.site_spec.view"),
            Some("postgres.design.site_spec.resolve"),
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Basis {
    pages: Vec<Page>,
    design: Option<SiteDesignV2>,
    assignments: Vec<Assignment>,
    bound_plan: Option<u64>,
}

pub(crate) async fn resolve_design(
    pool: &PgPool,
    request: &DesignQuery,
    run: KnowledgeSchemaRun<'_>,
) -> Result<DesignView, Failure> {
    request.validate(run.tenant_id)?;
    let Json(basis): Json<Basis> =
        sqlx::query_scalar("SELECT pipeline.resolve_site_design_v1($1,$2,$3,$4,$5)")
            .bind(run.run_id)
            .bind(run.parent_run)
            .bind(run.parent_start)
            .bind(run.input_bytes)
            .bind(run.instance)
            .fetch_one(pool)
            .await
            .map_err(db_error)?;
    request.resolve(
        basis.bound_plan,
        basis.design.as_ref(),
        basis.assignments,
        &basis.pages,
    )
}

pub(crate) async fn commit_assignments(
    pool: &PgPool,
    request: &DesignAssignmentPatch,
    run: KnowledgeSchemaRun<'_>,
    dispatch: &str,
) -> Result<DesignRevision, Failure> {
    request.validate(run.tenant_id)?;
    let mut tx = pool.begin().await.map_err(db_error)?;
    let stmt = "SELECT pipeline.commit_site_design_v2($1,$2,$3,$4,$5,$6,$7)";
    let Json(basis): Json<Basis> = sqlx::query_scalar(stmt)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch)
        .bind(run.instance)
        .bind(Option::<Json<Vec<Assignment>>>::None)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let rules = request.apply(basis.assignments, &basis.pages)?;
    let Json(receipt): Json<DesignRevision> = sqlx::query_scalar(stmt)
        .bind(run.run_id)
        .bind(run.parent_run)
        .bind(run.parent_start)
        .bind(run.input_bytes)
        .bind(dispatch)
        .bind(run.instance)
        .bind(Json(&rules))
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    if !receipt.summary.valid()
        || receipt.scope != request.scope
        || receipt.plan_revision != request.plan_revision
        || receipt.assignments != rules
        || receipt.summary.reason != request.reason
        || receipt.summary.revision != request.expected_revision + 1
        || receipt.summary.dispatch_key != dispatch
        || receipt.summary.input_sha256 != sha256(run.input_bytes)
    {
        return Err(Failure::ReceiptInvalid);
    }
    tx.commit().await.map_err(|_| Failure::OutcomeUnknown)?;
    Ok(receipt)
}
