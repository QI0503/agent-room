//! iOS 推送（`specs/ios-app/push.md`）：登记了推送的手机（`push_device`），和推送要认的房间、名字、Agent。
//!
//! 推送的端口回 `DomainResult`：这里先照别的模块一样算出仓储错误，交出去之前再换成领域错误
//! （[`domain_failure`]）。用例层对库出的错一律当依赖出错，操作名和错误的种类留在错误里给日志看。

mod devices;
mod directory;

use agent_room_application::persistence::{RepositoryError, RepositoryErrorKind};
use agent_room_domain::DomainError;

fn domain_failure(error: &RepositoryError) -> DomainError {
    let operation = error.operation();
    let rule = match error.kind() {
        // 账户不是还在用的：不许替它登记。
        RepositoryErrorKind::Forbidden => return DomainError::Forbidden { action: operation },
        // 两次登记撞在一起、重试了还是撞上：再登记一次就好。
        RepositoryErrorKind::Conflict => "conflict",
        RepositoryErrorKind::Constraint => "constraint",
        RepositoryErrorKind::NotFound => "not_found",
        RepositoryErrorKind::Unavailable => "unavailable",
        RepositoryErrorKind::CorruptData => "corrupt_data",
    };
    DomainError::InvariantViolation {
        entity: operation,
        rule,
    }
}

#[cfg(test)]
mod tests {
    use agent_room_application::persistence::{RepositoryError, RepositoryErrorKind};
    use agent_room_domain::DomainError;

    use super::domain_failure;

    #[test]
    fn 库出的错换成领域错误时留着操作名和种类() {
        assert_eq!(
            domain_failure(&RepositoryError::new(
                "push_device.save",
                RepositoryErrorKind::Forbidden
            )),
            DomainError::Forbidden {
                action: "push_device.save"
            }
        );
        assert_eq!(
            domain_failure(&RepositoryError::new(
                "push_device.save",
                RepositoryErrorKind::Conflict
            )),
            DomainError::InvariantViolation {
                entity: "push_device.save",
                rule: "conflict"
            }
        );
    }
}
