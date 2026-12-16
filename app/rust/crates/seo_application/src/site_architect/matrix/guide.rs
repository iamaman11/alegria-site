//! Bounded views of #94 and #235. Search by user goal, then inspect an exact
//! contract. A review neither adds aliases nor changes an operation's rights.
use super::{bundled, operation_ref, MatrixError, OperationRef, ToolDescription};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct Review {
    tasks: BTreeMap<String, Task>,
    actions: BTreeMap<String, Target>,
    contracts: BTreeMap<String, Assessment>,
    proposals: BTreeMap<String, Proposal>,
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct Task {
    name: String,
    outcome: String,
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct Target {
    name: String,
    tasks: Vec<String>,
    stage: u8,
    intent: String,
    effect: String,
    acceptance: String,
    #[serde(default)]
    gap: bool,
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct Assessment {
    number: u16,
    stage: u8,
    decision: String,
    actions: Vec<String>,
    user: String,
    check: String,
    #[serde(default)]
    successors: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct Proposal {
    name: String,
    actions: Vec<String>,
    change: String,
    scope: String,
}

#[derive(Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct RelatedContract {
    operation: OperationRef,
    review: &'static Assessment,
    installed_owner: Option<String>,
    installed_effects: Option<std::collections::BTreeSet<operation_protocol::EffectId>>,
}

#[derive(Serialize)]
#[cfg_attr(feature = "mcp-schema", derive(schemars::JsonSchema))]
pub struct ProductGuide {
    status: &'static str,
    selection: String,
    tasks: BTreeMap<&'static str, &'static Task>,
    targets: BTreeMap<&'static str, &'static Target>,
    related_contracts: Vec<RelatedContract>,
    proposals: BTreeMap<&'static str, &'static Proposal>,
    next_action: &'static str,
    execution: &'static str,
}

/// Only an exact target expands its contracts and research. A task may cover
/// many targets, and the index must remain small enough for a new session.
pub fn product_guide(
    selection: &str,
    tools: &[ToolDescription],
) -> Result<ProductGuide, MatrixError> {
    let review = &bundled()?.product_review;
    let mut result = ProductGuide {
        status: "product_review_only",
        selection: selection.to_owned(),
        tasks: BTreeMap::new(),
        targets: BTreeMap::new(),
        related_contracts: Vec::new(),
        proposals: BTreeMap::new(),
        next_action: "Select one task code in guide.",
        execution: "not_started",
    };
    if selection == "tasks" {
        for (key, task) in &review.tasks {
            result.tasks.insert(key, task);
        }
    } else if let Some((id, task)) = review.tasks.get_key_value(selection) {
        result.tasks.insert(id, task);
        for (key, target) in &review.actions {
            if target.tasks.contains(id) {
                result.targets.insert(key, target);
            }
        }
        result.next_action =
            "Select one target code in guide. Targets are design goals, not operation IDs.";
    } else if let Some((id, target)) = review.actions.get_key_value(selection) {
        result.targets.insert(id, target);
        for (key, assessment) in &review.contracts {
            if !assessment.actions.contains(id) {
                continue;
            }
            let operation = operation_ref(key)?;
            let installed = tools.iter().find(|t| t.operation == operation);
            result.related_contracts.push(RelatedContract {
                operation,
                review: assessment,
                installed_owner: installed.map(|t| t.owner.clone()),
                installed_effects: installed.map(|t| t.effects.clone()),
            });
        }
        for (key, proposal) in &review.proposals {
            if proposal.actions.contains(id) {
                result.proposals.insert(key, proposal);
            }
        }
        result.next_action = if result.related_contracts.is_empty() {
            "No direct contract mapped. Do not substitute another operation or assume readiness."
        } else {
            "Review the author's decision and required checks. Inspect the exact operation and its actual permissions before use. Related contracts are not interchangeable."
        };
    } else {
        return Err(MatrixError::UnknownSelection);
    }
    Ok(result)
}
