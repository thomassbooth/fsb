use std::error::Error;

/// Errors are sentences for the user: nothing in fsb acts on which one it was.
pub type Result<T> = std::result::Result<T, Box<dyn Error>>;
