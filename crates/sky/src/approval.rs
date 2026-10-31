// Sky by NEXCORE · Created by Teo
// Copyright (c) 2026 Teo
// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;

use crate::artifacts::Package;
use crate::independent_review::Review;
use crate::native_fs::Root;
use crate::workspace::Prepared;

pub const APPROVAL_CONSUMED: &str = "APPROVAL_CONSUMED";

#[derive(Debug, PartialEq, Eq)]
struct BoundIdentity {
    path: PathBuf,
    dev: u64,
    inode: u64,
}

impl BoundIdentity {
    fn from_root(root: &Root) -> Self {
        Self {
            path: root.path.clone(),
            dev: root.dev,
            inode: root.inode,
        }
    }

    fn check_root(&self, root: &Root, name: &str) -> Result<(), String> {
        if root.path != self.path {
            return Err(format!(
                "{} path mismatch: expected '{}', got '{}'",
                name,
                self.path.display(),
                root.path.display()
            ));
        }
        if root.dev != self.dev || root.inode != self.inode {
            return Err(format!(
                "{} device/inode mismatch: expected dev={}, inode={}; got dev={}, inode={}",
                name, self.dev, self.inode, root.dev, root.inode
            ));
        }
        root.verify_visible_root()?;
        Ok(())
    }
}

pub struct Approval {
    consumed: bool,
    package_digest: String,
    review_digest: String,
    revision: String,
    contract_digest: String,
    operator_sha256: String,
    source_root: BoundIdentity,
    producer_workspace: BoundIdentity,
    producer_control: BoundIdentity,
    producer_artifacts: BoundIdentity,
    review_workspace: BoundIdentity,
}

pub(crate) struct Permit {
    package_digest: String,
    review_digest: String,
    revision: String,
    contract_digest: String,
    operator_sha256: String,
    source_root: BoundIdentity,
    producer_workspace: BoundIdentity,
    producer_control: BoundIdentity,
    producer_artifacts: BoundIdentity,
    review_workspace: BoundIdentity,
}

impl Approval {
    pub fn issue(
        producer: &Prepared,
        package: &Package,
        review: &Review,
        expected_package_digest: &str,
        expected_review_digest: &str,
    ) -> Result<Self, String> {
        if expected_package_digest != package.digest() {
            return Err("explicit package digest mismatch".to_string());
        }
        if expected_review_digest != review.digest() {
            return Err("explicit review digest mismatch".to_string());
        }

        if package.digest() != review.package_digest() {
            return Err("package digest mismatch between package and review".to_string());
        }
        if package.revision() != review.revision() {
            return Err("revision mismatch between package and review".to_string());
        }

        // Review::verify performs the full Package::verify and Prepared::verify chain.
        review.verify(producer, package)?;

        // Verify visible roots for producer roots
        producer.state.source.verify_visible_root()?;
        producer.workspace.verify_visible_root()?;
        producer.control.verify_visible_root()?;
        producer.artifacts.verify_visible_root()?;

        // Bind Review.workspace path/device/inode through native Root::open
        let review_ws_path = review.workspace();
        let opened_review_root = Root::open(review_ws_path)?;
        opened_review_root.verify_visible_root()?;

        let authority = producer.authority();

        let source_root = BoundIdentity::from_root(&producer.state.source);
        let producer_workspace = BoundIdentity::from_root(&producer.workspace);
        let producer_control = BoundIdentity::from_root(&producer.control);
        let producer_artifacts = BoundIdentity::from_root(&producer.artifacts);
        let review_workspace = BoundIdentity::from_root(&opened_review_root);

        // Final proof recheck before returning unconsumed token
        review.verify(producer, package)?;

        Ok(Self {
            consumed: false,
            package_digest: package.digest().to_string(),
            review_digest: review.digest().to_string(),
            revision: package.revision().to_string(),
            contract_digest: authority.digest.clone(),
            operator_sha256: authority.operator_sha256.clone(),
            source_root,
            producer_workspace,
            producer_control,
            producer_artifacts,
            review_workspace,
        })
    }

    pub fn is_consumed(&self) -> bool {
        self.consumed
    }

    pub(crate) fn take(
        &mut self,
        producer: &Prepared,
        package: &Package,
        review: &Review,
    ) -> Result<Permit, String> {
        if self.consumed {
            return Err(APPROVAL_CONSUMED.to_string());
        }

        // Set consumed=true BEFORE ANY validation/read/proof check.
        // Any failure leaves consumed permanently.
        self.consumed = true;

        if package.digest() != self.package_digest {
            return Err("package digest mismatch with approval token".to_string());
        }
        if review.digest() != self.review_digest {
            return Err("review digest mismatch with approval token".to_string());
        }
        if package.revision() != self.revision || review.revision() != self.revision {
            return Err("revision mismatch with approval token".to_string());
        }

        let authority = producer.authority();
        if authority.digest != self.contract_digest {
            return Err("contract digest mismatch with approval token".to_string());
        }
        if authority.operator_sha256 != self.operator_sha256 {
            return Err("operator sha256 mismatch with approval token".to_string());
        }

        // Revalidate stored root bindings against live roots
        self.source_root
            .check_root(&producer.state.source, "source root")?;
        self.producer_workspace
            .check_root(&producer.workspace, "producer workspace")?;
        self.producer_control
            .check_root(&producer.control, "producer control")?;
        self.producer_artifacts
            .check_root(&producer.artifacts, "producer artifacts")?;

        let opened_review_root = Root::open(review.workspace())?;
        self.review_workspace
            .check_root(&opened_review_root, "review workspace")?;

        // Retain the complete nested proof at the consumption boundary.
        review.verify(producer, package)?;

        Ok(Permit {
            package_digest: self.package_digest.clone(),
            review_digest: self.review_digest.clone(),
            revision: self.revision.clone(),
            contract_digest: self.contract_digest.clone(),
            operator_sha256: self.operator_sha256.clone(),
            source_root: BoundIdentity {
                path: self.source_root.path.clone(),
                dev: self.source_root.dev,
                inode: self.source_root.inode,
            },
            producer_workspace: BoundIdentity {
                path: self.producer_workspace.path.clone(),
                dev: self.producer_workspace.dev,
                inode: self.producer_workspace.inode,
            },
            producer_control: BoundIdentity {
                path: self.producer_control.path.clone(),
                dev: self.producer_control.dev,
                inode: self.producer_control.inode,
            },
            producer_artifacts: BoundIdentity {
                path: self.producer_artifacts.path.clone(),
                dev: self.producer_artifacts.dev,
                inode: self.producer_artifacts.inode,
            },
            review_workspace: BoundIdentity {
                path: self.review_workspace.path.clone(),
                dev: self.review_workspace.dev,
                inode: self.review_workspace.inode,
            },
        })
    }
}

impl Permit {
    pub(crate) fn verify(
        &self,
        producer: &Prepared,
        package: &Package,
        review: &Review,
    ) -> Result<(), String> {
        if package.digest() != self.package_digest {
            return Err("package digest mismatch with permit".to_string());
        }
        if review.digest() != self.review_digest {
            return Err("review digest mismatch with permit".to_string());
        }
        if package.revision() != self.revision || review.revision() != self.revision {
            return Err("revision mismatch with permit".to_string());
        }

        let authority = producer.authority();
        if authority.digest != self.contract_digest {
            return Err("contract digest mismatch with permit".to_string());
        }
        if authority.operator_sha256 != self.operator_sha256 {
            return Err("operator sha256 mismatch with permit".to_string());
        }

        self.source_root
            .check_root(&producer.state.source, "source root")?;
        self.producer_workspace
            .check_root(&producer.workspace, "producer workspace")?;
        self.producer_control
            .check_root(&producer.control, "producer control")?;
        self.producer_artifacts
            .check_root(&producer.artifacts, "producer artifacts")?;

        let opened_review_root = Root::open(review.workspace())?;
        self.review_workspace
            .check_root(&opened_review_root, "review workspace")?;

        review.verify(producer, package)?;

        Ok(())
    }
}
