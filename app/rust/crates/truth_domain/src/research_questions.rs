//! Independent research notes, not an assignment or approval workflow.

use operation_protocol::{Operation, OperationContract};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::knowledge_model::{key_valid, KnowledgeScopeV1};
use crate::knowledge_schema_store::KnowledgeSchemaFailureV1 as Failure;

fn bounded(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

const MAX_QUESTION_ROWS: u16 = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResearchQuestionStateV1 {
    Open,
    Resolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResearchQuestionCommitV1 {
    pub scope: KnowledgeScopeV1,
    pub question_key: String,
    pub expected_revision: u64,
    pub revision: u64,
    pub question: String,
    pub state: ResearchQuestionStateV1,
    pub reason: String,
}

impl ResearchQuestionCommitV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !key_valid(&self.question_key)
            || !(1..=i64::MAX as u64).contains(&self.revision)
            || self.expected_revision.checked_add(1) != Some(self.revision)
            || !bounded(&self.question)
            || !bounded(&self.reason)
            || (self.revision == 1 && self.state != ResearchQuestionStateV1::Open)
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecordedResearchQuestionV1 {
    pub commit: ResearchQuestionCommitV1,
    pub recorded_by: String,
    pub recorded_at_utc_seconds: u64,
    pub dispatch_key: String,
}

impl RecordedResearchQuestionV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if self.commit.validate(tenant).is_err()
            || self.recorded_by.trim().is_empty()
            || self.recorded_by.len() > 256
            || self.recorded_at_utc_seconds == 0
            || self.dispatch_key.len() != 64
            || !self
                .dispatch_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Failure::ReceiptInvalid);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ResearchQuestionCommitResultV1 {
    Recorded {
        record: RecordedResearchQuestionV1,
    },
    Duplicate {
        existing: RecordedResearchQuestionV1,
    },
}

impl ResearchQuestionCommitResultV1 {
    pub fn validate_for(
        &self,
        request: &ResearchQuestionCommitV1,
        dispatch_key: &str,
        tenant: &str,
    ) -> Result<(), Failure> {
        match self {
            Self::Recorded { record } => {
                record.validate(tenant)?;
                if &record.commit != request || record.dispatch_key != dispatch_key {
                    return Err(Failure::ReceiptInvalid);
                }
            }
            Self::Duplicate { existing } => {
                existing.validate(tenant)?;
                if request.state != ResearchQuestionStateV1::Open
                    || existing.commit.state != ResearchQuestionStateV1::Open
                    || existing.commit.scope != request.scope
                    || existing.commit.question != request.question
                    || existing.commit.question_key == request.question_key
                {
                    return Err(Failure::ReceiptInvalid);
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResearchQuestionCursorV1 {
    pub question_key: String,
    pub revision: u64,
}

impl ResearchQuestionCursorV1 {
    fn from_record(record: &RecordedResearchQuestionV1) -> Self {
        Self {
            question_key: record.commit.question_key.clone(),
            revision: record.commit.revision,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResearchQuestionViewV1 {
    History,
    CurrentOpen,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResearchQuestionQueryV1 {
    pub scope: KnowledgeScopeV1,
    pub question_key: Option<String>,
    pub view: ResearchQuestionViewV1,
    pub after: Option<ResearchQuestionCursorV1>,
    #[schemars(range(min = 1, max = MAX_QUESTION_ROWS))]
    pub limit: u16,
}

impl ResearchQuestionQueryV1 {
    pub fn validate(&self, tenant: &str) -> Result<(), Failure> {
        if !self.scope.valid_for(tenant) {
            return Err(Failure::AdmissionDenied);
        }
        if !(1..=MAX_QUESTION_ROWS).contains(&self.limit)
            || self
                .question_key
                .as_ref()
                .is_some_and(|key| !key_valid(key))
            || self.after.as_ref().is_some_and(|cursor| {
                !key_valid(&cursor.question_key)
                    || !(1..=i64::MAX as u64).contains(&cursor.revision)
                    || self
                        .question_key
                        .as_ref()
                        .is_some_and(|key| key != &cursor.question_key)
            })
        {
            return Err(Failure::InvalidInput);
        }
        Ok(())
    }

    pub fn page(
        &self,
        mut records: Vec<RecordedResearchQuestionV1>,
        tenant: &str,
    ) -> Result<ResearchQuestionPageV1, Failure> {
        self.validate(tenant)?;
        let limit = usize::from(self.limit);
        if records.len() > limit + 1 {
            return Err(Failure::ReceiptInvalid);
        }
        let mut previous = self.after.clone();
        for record in &records {
            record.validate(tenant)?;
            let cursor = ResearchQuestionCursorV1::from_record(record);
            if record.commit.scope != self.scope
                || self
                    .question_key
                    .as_ref()
                    .is_some_and(|key| key != &cursor.question_key)
                || previous.as_ref().is_some_and(|key| key >= &cursor)
                || (self.view == ResearchQuestionViewV1::CurrentOpen
                    && (record.commit.state != ResearchQuestionStateV1::Open
                        || previous
                            .as_ref()
                            .is_some_and(|key| key.question_key == cursor.question_key)))
            {
                return Err(Failure::ReceiptInvalid);
            }
            previous = Some(cursor);
        }
        let next_after = if records.len() > limit {
            records.truncate(limit);
            records.last().map(ResearchQuestionCursorV1::from_record)
        } else {
            None
        };
        Ok(ResearchQuestionPageV1 {
            records,
            next_after,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResearchQuestionPageV1 {
    pub records: Vec<RecordedResearchQuestionV1>,
    pub next_after: Option<ResearchQuestionCursorV1>,
}

pub struct CommitResearchQuestion;

impl Operation for CommitResearchQuestion {
    type Input = ResearchQuestionCommitV1;
    type Output = ResearchQuestionCommitResultV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.research_question.commit",
            "postgres_store",
            &[("input", "knowledge.research_question_commit")],
            ("output", "knowledge.research_question_commit_result"),
            Some("postgres.knowledge.research_question.commit"),
        )
    }
}

pub struct QueryResearchQuestions;

impl Operation for QueryResearchQuestions {
    type Input = ResearchQuestionQueryV1;
    type Output = ResearchQuestionPageV1;
    type Failure = Failure;

    fn contract() -> OperationContract {
        crate::verified_support_contract::contract(
            "knowledge.research_questions.query",
            "postgres_store",
            &[("input", "knowledge.research_question_query")],
            ("output", "knowledge.research_question_page"),
            Some("postgres.knowledge.research_questions.query"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(key: &str, revision: u64) -> RecordedResearchQuestionV1 {
        RecordedResearchQuestionV1 {
            commit: ResearchQuestionCommitV1 {
                scope: KnowledgeScopeV1 {
                    tenant_id: "tenant".into(),
                    site_key: "catalog".into(),
                    topic_key: "furniture".into(),
                },
                question_key: key.into(),
                expected_revision: revision - 1,
                revision,
                question: "Which certificate establishes the material origin?".into(),
                state: ResearchQuestionStateV1::Open,
                reason: "Find the dated document".into(),
            },
            recorded_by: "installed-principal".into(),
            recorded_at_utc_seconds: 123,
            dispatch_key: "a".repeat(64),
        }
    }

    #[test]
    fn question_history_and_current_open_are_distinct() {
        let first = record("material-origin", 1);
        let mut second = record("material-origin", 2);
        second.commit.state = ResearchQuestionStateV1::Resolved;
        let mut query = ResearchQuestionQueryV1 {
            scope: first.commit.scope.clone(),
            question_key: None,
            view: ResearchQuestionViewV1::History,
            after: None,
            limit: 1,
        };
        let page = query
            .page(vec![first.clone(), second.clone()], "tenant")
            .unwrap();
        assert_eq!(page.records, vec![first.clone()]);
        assert_eq!(
            page.next_after,
            Some(ResearchQuestionCursorV1::from_record(&first))
        );
        query.after = page.next_after;
        assert_eq!(
            query.page(vec![first.clone()], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        assert_eq!(
            query.page(vec![second.clone()], "tenant").unwrap().records,
            vec![second.clone()]
        );
        query.after = None;
        query.view = ResearchQuestionViewV1::CurrentOpen;
        assert_eq!(
            query.page(vec![second], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        let mut foreign = first.clone();
        foreign.commit.scope.topic_key = "another-topic".into();
        assert_eq!(
            query.page(vec![foreign], "tenant"),
            Err(Failure::ReceiptInvalid)
        );
        let mut copy = first.commit.clone();
        copy.question_key = "copy".into();
        assert!(
            ResearchQuestionCommitResultV1::Duplicate { existing: first }
                .validate_for(&copy, &"b".repeat(64), "tenant")
                .is_ok()
        );
    }
}
