// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

//! OCI inspection contracts. Each phase validates evidence before issuing its snapshot.

mod stored;
pub use stored::{
    CONFIG_BOUNDS, Expected, INVALID_CONFIG, STALE_CONFIG, STORED_FAILED, StoredSnapshot,
    read_stored_constraints, validate_stored_constraints,
};
mod connection;
pub use connection::{
    CONNECTION_BOUNDS, CONNECTION_FAILED, ConnectedSnapshot, ConnectionExpected,
    INVALID_CONNECTION, STALE_CONNECTION, read_connected_constraints, validate_named_connection,
};
mod guest;
pub use guest::{
    GUEST_BOUNDS, GuestExpected, GuestSnapshot, INVALID_GUEST, validate_guest_constraints,
};
mod host;
pub use host::{
    HOST_BOUNDS, HOST_FAILED, HostExpected, HostSnapshot, INVALID_HOST, STALE_HOST,
    read_host_constraints,
};
mod spec;
pub use spec::{
    INVALID_OCI_SPEC, OCI_SPEC_BOUNDS, OciSpecExpected, OciSpecSnapshot, validate_oci_spec,
};
mod initialized;
pub use initialized::{
    INVALID_OCI_INIT, OCI_INIT_BOUNDS, OciInitExpected, OciInitSnapshot,
    validate_initialized_container, validate_initialized_container_with_budget,
};
mod running;
pub use running::{
    INVALID_OCI_RUNNING, OCI_RUNNING_BOUNDS, OciRunningSnapshot, validate_running_container,
};
