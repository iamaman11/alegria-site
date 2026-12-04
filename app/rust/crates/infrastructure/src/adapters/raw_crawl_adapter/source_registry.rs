// Legacy crawler and Truth write use the same PostgreSQL source registry.
pub use postgres_store::truth_source_registry::{ensure_source, ensure_source_in_tx};
use postgres_store::truth_source_registry::source_type_for_section;
