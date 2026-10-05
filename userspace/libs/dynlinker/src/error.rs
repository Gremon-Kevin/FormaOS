use alloc::vec::Vec;

pub(crate) type LinkResult<T> = Result<T, LinkError>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkError {
    message: Vec<u8>,
    status: i32,
}

impl LinkError {
    pub(crate) fn new(message: &[u8]) -> Self {
        Self {
            message: message.to_vec(),
            status: -1,
        }
    }

    pub(crate) fn with_status(status: i32, message: &[u8]) -> Self {
        Self {
            message: message.to_vec(),
            status,
        }
    }

    pub(crate) fn with_detail(prefix: &[u8], detail: &[u8]) -> Self {
        let mut message = Vec::with_capacity(prefix.len() + detail.len());
        message.extend_from_slice(prefix);
        message.extend_from_slice(detail);
        Self {
            message,
            status: -1,
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.message
    }

    pub(crate) fn status(&self) -> i32 {
        self.status
    }
}
