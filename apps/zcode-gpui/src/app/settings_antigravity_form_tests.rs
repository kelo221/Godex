use super::*;
use crate::provider_settings::antigravity::AntigravityView;

fn account(id: &str) -> Account {
    let view =
        AntigravityView::from_value(&crate::provider_settings::antigravity::tests::sample_view())
            .unwrap();
    view.account(id).unwrap().clone()
}

fn draft(label: &str, method: &str) -> Draft {
    Draft {
        label: label.into(),
        method: method.into(),
        ..Default::default()
    }
}

#[test]
fn add_sends_only_the_fields_of_the_chosen_method() {
    let mut d = draft("  Work  ", "gemini-api-key");
    d.project = "ignored".into();
    d.api_key = "AIza".into();
    assert_eq!(
        form_operation(None, false, &d).unwrap(),
        json!({ "type": "addAccount", "label": "Work", "authMethod": "gemini-api-key", "apiKey": "AIza" })
    );
    let mut d = draft("Ent", "oauth-business");
    d.project = "p".into();
    d.api_key = "never sent".into();
    assert_eq!(
        form_operation(None, false, &d).unwrap(),
        json!({ "type": "addAccount", "label": "Ent", "authMethod": "oauth-business", "gcpProject": "p" })
    );
    assert!(form_operation(None, false, &draft("  ", "oauth-personal")).is_none());
}

#[test]
fn edit_keeps_a_blank_key_and_sends_changed_method_only() {
    let platform = account("acc_p");
    let mut d = draft("Platform", "agent-platform");
    d.project = "proj".into();
    assert_eq!(
        form_operation(Some(&platform), true, &d).unwrap(),
        json!({
            "type": "updateAccount", "accountId": "acc_p", "label": "Platform",
            "gcpProject": "proj", "gcpLocation": ""
        })
    );
    let key = account("acc_k");
    let mut d = draft("Key", "agent-platform");
    d.api_key = "new".into();
    let op = form_operation(Some(&key), true, &d).unwrap();
    assert_eq!(op["authMethod"], "agent-platform");
    assert_eq!(op["apiKey"], "new");
    // 编辑的账号已被删除：不发送。
    assert!(form_operation(None, true, &draft("x", "oauth-personal")).is_none());
}
