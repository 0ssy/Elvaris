//! Security tests for Milestone 14.

#[cfg(test)]
mod tests {
    use kernel::security::{Credentials, ROOT_UID, USER_UID};
    use kernel::security::authz::{authorize, AccessMode, Resource, ResourceType};
    use kernel::security::error::SecurityError;
    use kernel::fs::{Access, Identity, Owner, Permissions};

    #[test]
    fn root_is_privileged() {
        let creds = Credentials::root();
        assert!(creds.is_privileged());
        assert_eq!(creds.uid, ROOT_UID);
    }

    #[test]
    fn user_is_not_privileged() {
        let creds = Credentials::user();
        assert!(!creds.is_privileged());
        assert_eq!(creds.uid, USER_UID);
    }

    #[test]
    fn system_owned_programs_are_publicly_runnable_but_not_world_writable() {
        let user = Identity { uid: USER_UID, gid: USER_UID };
        let root = Identity::system();
        let program = Permissions::program();
        assert!(program.allows(&user, Access::Read));
        assert!(program.allows(&user, Access::Execute));
        assert!(!program.allows(&user, Access::Write));
        assert!(program.allows(&root, Access::Write));
        assert!(!Owner::System.matches(&user));
    }

    #[test]
    fn system_directories_allow_traversal_but_reserve_writes_for_root() {
        let user = Identity { uid: USER_UID, gid: USER_UID };
        let system_dir = Permissions::system_directory();
        assert!(system_dir.allows(&user, Access::Read));
        assert!(system_dir.allows(&user, Access::Execute));
        assert!(!system_dir.allows(&user, Access::Write));
        assert!(system_dir.allows(&Identity::system(), Access::Write));
        assert!(Permissions::directory().allows(&user, Access::Write));
    }

    #[test]
    fn identity_values_must_fit_the_persistent_filesystem_format() {
        assert!(Identity { uid: u32::MAX as u64, gid: 0 }.is_valid());
        assert!(!Identity { uid: u32::MAX as u64 + 1, gid: 0 }.is_valid());
        assert!(!Identity { uid: 1, gid: u32::MAX as u64 + 1 }.is_valid());
    }

    #[test]
    fn credentials_inherit() {
        let parent = Credentials::root();
        let child = Credentials::inherit_from(&parent);
        assert_eq!(child.uid, parent.uid);
        assert_eq!(child.privileged, parent.privileged);
    }

    #[test]
    fn root_can_access_kernel() {
        let creds = Credentials::root();
        let resource = Resource {
            resource_type: ResourceType::Kernel,
            owner_uid: 0,
            owner_gid: 0,
            permissions: None,
            protected: true,
        };
        assert!(authorize(&creds, &resource, AccessMode::Admin).is_ok());
    }

    #[test]
    fn user_cannot_access_kernel() {
        let creds = Credentials::user();
        let resource = Resource {
            resource_type: ResourceType::Kernel,
            owner_uid: 0,
            owner_gid: 0,
            permissions: None,
            protected: true,
        };
        assert_eq!(authorize(&creds, &resource, AccessMode::Admin), Err(SecurityError::PermissionDenied));
    }
}
