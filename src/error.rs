// SPDX-License-Identifier: Apache-2.0

use std::io;

use datafusion::error::DataFusionError;

pub(crate) type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error("{0}")]
    Usage(String),
    #[error("{0}")]
    Command(String),
    #[error("Interrupted")]
    Interrupted,
    #[error("Command timed out after {0}s")]
    Timeout(u64),
    #[error(transparent)]
    Fluss(#[from] fluss::error::Error),
    #[error(transparent)]
    DataFusion(#[from] DataFusionError),
    #[error(transparent)]
    Arrow(#[from] datafusion::arrow::error::ArrowError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(_) => 2,
            Self::Interrupted => 130,
            _ => 1,
        }
    }
}
