//! In-memory reference implementation. It passes the same conformance suite as
//! the SQLite adapter, which is what makes use-case tests fast and hermetic.

pub use wa_domain::fakes::InMemoryState;
