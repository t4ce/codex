//! SPIFFE's Workload API uses Unix-domain sockets unavailable to TRUEOS Blueprints.

use crate::WorkloadIdentityError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpiffeWorkloadApi;

impl SpiffeWorkloadApi {
    pub fn new(
        endpoint: &str,
        audience: String,
        spiffe_id: Option<String>,
    ) -> Result<Self, WorkloadIdentityError> {
        let _ = (endpoint, audience, spiffe_id);
        Err(WorkloadIdentityError::UnsupportedSpiffePlatform)
    }

    pub(crate) async fn fetch_assertion(&self) -> Result<String, WorkloadIdentityError> {
        Err(WorkloadIdentityError::UnsupportedSpiffePlatform)
    }
}
