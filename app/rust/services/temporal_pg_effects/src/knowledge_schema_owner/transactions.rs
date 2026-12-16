//! Writes whose projected receipt must fit before the transaction can commit.
use super::{activity_failure, terminal, Failure, KnowledgeSchemaOwner};
use operation_protocol::{Operation, OwnerInvocationV1, OwnerResultV1};
use postgres_store::knowledge_schema_store::{
    commit, import_authored_source, persist_supplied_office_in_tx, persist_supplied_pdf_in_tx,
    resolve_supplied_office_in_tx, resolve_supplied_pdf_in_tx, KnowledgeSchemaRun,
};
use sqlx::PgPool;
use temporalio_sdk::activities::ActivityError;
use truth_domain::authored_source::{
    AuthoredSourceReceiptV1, ImportAuthoredSource, ImportSuppliedOffice, ImportSuppliedPdf,
};
use truth_domain::knowledge_schema_store::{CommitKnowledgeSchema, KnowledgeSchemaCommitReceiptV1};

impl KnowledgeSchemaOwner {
    pub(super) async fn commit_schema(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: <CommitKnowledgeSchema as Operation>::Input,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        // Check the exact projected result before a durable mutation.
        let expected = KnowledgeSchemaCommitReceiptV1 {
            schema: input.schema.clone(),
            dispatch_key: checked.execution_key.clone(),
            previous_revision: input.expected_revision,
        };
        let result = self.result(invocation, &expected)?;
        let stored = commit(pool, &input, run, &checked.execution_key)
            .await
            .map_err(activity_failure)?;
        if stored != expected {
            return Err(terminal(Failure::ReceiptInvalid));
        }
        Ok(result)
    }

    pub(super) async fn import_text(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: <ImportAuthoredSource as Operation>::Input,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let expected = AuthoredSourceReceiptV1 {
            source: input.summary(),
            dispatch_key: checked.execution_key.clone(),
        };
        let result = self.result(invocation, &expected)?;
        let stored = import_authored_source(pool, &input, run, &checked.execution_key)
            .await
            .map_err(activity_failure)?;
        if stored != expected {
            return Err(terminal(Failure::ReceiptInvalid));
        }
        Ok(result)
    }

    pub(super) async fn import_pdf(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: <ImportSuppliedPdf as Operation>::Input,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let root = std::env::var_os("SEO_STATIC_RELEASE_ROOT")
            .map(std::path::PathBuf::from)
            .filter(|root| root.is_absolute())
            .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
        let mut tx = pool
            .begin()
            .await
            .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?;
        let original = resolve_supplied_pdf_in_tx(&mut tx, &input, &run, &checked.execution_key)
            .await
            .map_err(activity_failure)?;
        let tenant = run.tenant_id.to_owned();
        let material = tokio::task::spawn_blocking(move || {
            use source_pdf::media::MediaPdfPreparationFailureV1 as PdfFailure;
            let site = editorial_core::media_library::MediaSiteV1 {
                tenant_id: tenant.clone(),
                site_key: input.scope.site_key.clone(),
            };
            let prepared =
                source_pdf::media::prepare_media_pdf_v1(&root, &site, &site, &original.manifest)
                    .map_err(|error| match error {
                        PdfFailure::ScopeMismatch => Failure::AdmissionDenied,
                        PdfFailure::UnsupportedFormat => Failure::InvalidInput,
                        PdfFailure::Storage(_) => Failure::ReceiptInvalid,
                        PdfFailure::Parse(error) => supplied_pdf_parse_failure(error),
                    })?;
            input.prepare_material(&tenant, &original, &prepared.sections)
        })
        .await
        .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?
        .map_err(activity_failure)?;
        let expected = AuthoredSourceReceiptV1 {
            source: material.summary(),
            dispatch_key: checked.execution_key.clone(),
        };
        let result = self.result(invocation, &expected)?;
        let stored = persist_supplied_pdf_in_tx(&mut tx, &material, &run, &checked.execution_key)
            .await
            .map_err(activity_failure)?;
        if stored != expected {
            return Err(terminal(Failure::ReceiptInvalid));
        }
        tx.commit()
            .await
            .map_err(|_| terminal(Failure::OutcomeUnknown))?;
        Ok(result)
    }

    pub(super) async fn import_office(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: <ImportSuppliedOffice as Operation>::Input,
    ) -> Result<OwnerResultV1, ActivityError> {
        let checked = &invocation.checked_dispatch;
        let root = std::env::var_os("SEO_STATIC_RELEASE_ROOT")
            .map(std::path::PathBuf::from)
            .filter(|root| root.is_absolute())
            .ok_or_else(|| terminal(Failure::OwnerNotInstalled))?;
        let mut tx = pool
            .begin()
            .await
            .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?;
        let original = resolve_supplied_office_in_tx(&mut tx, &input, &run, &checked.execution_key)
            .await
            .map_err(activity_failure)?;
        let tenant = run.tenant_id.to_owned();
        let material = tokio::task::spawn_blocking(move || {
            let site = editorial_core::media_library::MediaSiteV1 {
                tenant_id: tenant.clone(),
                site_key: input.scope.site_key.clone(),
            };
            let sections = source_office::prepare_media_office_v1(
                &root,
                &site,
                &original.manifest,
                input.format,
            )
            .map_err(supplied_office_failure)?;
            input.prepare_material(&tenant, &original, &sections)
        })
        .await
        .map_err(|_| activity_failure(Failure::PersistenceUnavailable))?
        .map_err(activity_failure)?;
        let expected = AuthoredSourceReceiptV1 {
            source: material.summary(),
            dispatch_key: checked.execution_key.clone(),
        };
        let result = self.result(invocation, &expected)?;
        let stored =
            persist_supplied_office_in_tx(&mut tx, &material, &run, &checked.execution_key)
                .await
                .map_err(activity_failure)?;
        if stored != expected {
            return Err(terminal(Failure::ReceiptInvalid));
        }
        tx.commit()
            .await
            .map_err(|_| terminal(Failure::OutcomeUnknown))?;
        Ok(result)
    }
}

fn supplied_office_failure(error: source_office::OfficeFailureV1) -> Failure {
    use source_office::OfficeFailureV1 as Office;

    match error {
        Office::ResourceLimit => Failure::ResultTooLarge,
        Office::InvalidIdentity | Office::Storage(_) => Failure::ReceiptInvalid,
        Office::InvalidPackage | Office::UnsupportedContent | Office::InvalidXml => {
            Failure::InvalidInput
        }
    }
}

pub(super) fn supplied_pdf_parse_failure(error: source_pdf::PdfParseFailureV1) -> Failure {
    use source_pdf::PdfParseFailureV1 as Pdf;

    match error {
        Pdf::InputTooLarge
        | Pdf::ObjectLimitExceeded
        | Pdf::LoadStreamLimitExceeded
        | Pdf::PageStreamLimitExceeded { .. }
        | Pdf::PageCountOutOfRange
        | Pdf::TextLimitExceeded { .. } => Failure::ResultTooLarge,
        Pdf::InvalidDigest => Failure::ReceiptInvalid,
        Pdf::InvalidDocument | Pdf::UnreadablePage { .. } | Pdf::EmptyPage { .. } => {
            Failure::InvalidInput
        }
    }
}

use truth_domain::knowledge_editions::{ImportMaterialRequest, Material, SaveSchemaRequest};
impl KnowledgeSchemaOwner {
    pub(super) async fn save_schema(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: SaveSchemaRequest,
    ) -> Result<OwnerResultV1, ActivityError> {
        self.commit_schema(invocation, pool, run, input.request)
            .await
    }
    pub(super) async fn import_material(
        &self,
        invocation: &OwnerInvocationV1,
        pool: &PgPool,
        run: KnowledgeSchemaRun<'_>,
        input: ImportMaterialRequest,
    ) -> Result<OwnerResultV1, ActivityError> {
        match input.request {
            Material::Text(req) => self.import_text(invocation, pool, run, req).await,
            Material::Office(req) => self.import_office(invocation, pool, run, req).await,
            Material::Pdf(req) => self.import_pdf(invocation, pool, run, req).await,
        }
    }
}
