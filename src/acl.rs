use keel_core::{AuthenticatedUser, ObjectAcl};

#[cfg(test)]
use keel_core::parse_legacy_object_acl;

pub(crate) fn share_grants_access(
    acl: &ObjectAcl,
    share_owner: &AuthenticatedUser,
    requested_right: &str,
    share_rights: &str,
) -> bool {
    matches!(requested_right, "r" | "w" | "x")
        && (share_rights.contains(requested_right)
            || (requested_right == "r"
                && (share_rights.contains('w') || share_rights.contains('x'))))
        && acl.has_access(share_owner, "w", &[], &[])
}

#[cfg(test)]
pub(crate) fn page_has_access(
    owner_id: Option<&str>,
    acl_string: &str,
    user: &AuthenticatedUser,
    right: &str,
    inherited_rights: &[&str],
    shared_rights: &[&str],
) -> bool {
    parse_legacy_object_acl(owner_id, Some(acl_string), "r:private;w:private")
        .is_ok_and(|acl: ObjectAcl| acl.has_access(user, right, inherited_rights, shared_rights))
}

#[cfg(test)]
mod tests {
    use keel_core::{AuthenticatedUser, parse_legacy_object_acl};

    use super::{page_has_access, share_grants_access};

    fn user(id: &str, roles: &[&str], permissions: &[&str]) -> AuthenticatedUser {
        AuthenticatedUser {
            id: id.to_owned(),
            roles: roles.iter().map(|value| (*value).to_owned()).collect(),
            permissions: permissions
                .iter()
                .map(|value| (*value).to_owned())
                .collect(),
        }
    }

    #[test]
    fn owner_has_each_supported_right_even_when_private() {
        let owner = user("owner", &[], &[]);
        for right in ["r", "w", "x"] {
            assert!(page_has_access(
                Some("owner"),
                "r:private;w:private;x:private",
                &owner,
                right,
                &[],
                &[]
            ));
        }
    }

    #[test]
    fn write_and_execute_each_imply_read_without_implying_each_other() {
        let reader = user("reader", &[], &[]);
        assert!(page_has_access(
            Some("owner"),
            "w:users:reader",
            &reader,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            Some("owner"),
            "x:users:reader",
            &reader,
            "r",
            &[],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "w:users:reader",
            &reader,
            "x",
            &[],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "x:users:reader",
            &reader,
            "w",
            &[],
            &[]
        ));
    }

    #[test]
    fn public_shared_role_permission_and_user_rules_are_distinct() {
        let guest = user("guest", &[], &[]);
        let member = user("member", &["editors"], &["wiki.edit"]);
        assert!(page_has_access(
            Some("owner"),
            "r:public",
            &guest,
            "r",
            &[],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "r:shared",
            &guest,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            Some("owner"),
            "r:shared",
            &member,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            Some("owner"),
            "r:role:editors",
            &member,
            "r",
            &[],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "r:role:other",
            &member,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            Some("owner"),
            "r:permission:wiki.edit",
            &member,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            Some("owner"),
            "r:users:member",
            &member,
            "r",
            &[],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "r:users:other",
            &member,
            "r",
            &[],
            &[]
        ));
    }

    #[test]
    fn inheritance_uses_only_the_matching_inherited_right() {
        let member = user("member", &[], &[]);
        assert!(page_has_access(
            Some("owner"),
            "r:inherit;w:inherit",
            &member,
            "w",
            &["w"],
            &[]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "r:inherit;w:inherit",
            &member,
            "w",
            &["r"],
            &[]
        ));
    }

    #[test]
    fn share_write_and_execute_imply_read_and_revalidate_owner_write() {
        let owner = user("share-owner", &[], &[]);
        let writable = parse_legacy_object_acl(
            Some("page-owner"),
            Some("r:private;w:users:share-owner"),
            "r:private;w:private",
        )
        .unwrap();
        assert!(share_grants_access(&writable, &owner, "r", "r"));
        assert!(share_grants_access(&writable, &owner, "r", "w"));
        assert!(share_grants_access(&writable, &owner, "r", "x"));
        assert!(!share_grants_access(&writable, &owner, "w", "r"));

        let revoked = parse_legacy_object_acl(
            Some("page-owner"),
            Some("r:private;w:users:someone-else"),
            "r:private;w:private",
        )
        .unwrap();
        assert!(!share_grants_access(&revoked, &owner, "r", "r"));
    }

    #[test]
    fn share_grant_requires_exact_requested_right_and_admin_override_is_external() {
        let reader = user("reader", &[], &[]);
        assert!(page_has_access(
            Some("owner"),
            "r:private;w:private",
            &reader,
            "r",
            &[],
            &["r"]
        ));
        assert!(!page_has_access(
            Some("owner"),
            "r:private;w:private",
            &reader,
            "w",
            &[],
            &["r"]
        ));
        let admin = user("admin", &[], &["admin"]);
        assert!(!page_has_access(
            Some("owner"),
            "r:private;w:private",
            &admin,
            "r",
            &[],
            &[]
        ));
        assert!(page_has_access(
            None,
            "r:private;w:private",
            &admin,
            "r",
            &[],
            &[]
        ));
    }
}
