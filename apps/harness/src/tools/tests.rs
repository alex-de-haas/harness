use super::*;

#[test]
fn profiles_send_only_explicit_skills_and_refresh_native_configuration_on_change() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    for ids in [json!([a, a]), json!(["../other"]), json!({}), json!([null])] {
        assert!(skill_ids(&json!({"skillIds":ids})).is_err());
    }
    let empty = skill_ids(&json!({})).ok().unwrap();
    let mut binding = json!({"provider":"test"});
    let mut body = json!({"configuration":{"connection":"target"}});
    assert!(same_skills(&binding, &empty));
    attach_skills(&mut body, &mut binding, empty.clone());
    assert!(body.get("requiredCapabilities").is_none());
    assert!(body["configuration"].get("skills").is_none());

    let ids = skill_ids(&json!({"skillIds":[b,a]})).ok().unwrap();
    assert!(!same_skills(&binding, &ids));
    attach_skills(&mut body, &mut binding, ids.clone());
    assert!(same_skills(&binding, &ids));
    assert!(!same_skills(&binding, &empty));
    assert_eq!(
        body["configuration"]["skills"],
        json!([{"skillId":b},{"skillId":a}])
    );
    assert_eq!(body["configuration"]["connection"], "target");
    assert_eq!(body["requiredCapabilities"], json!(["skills.catalog"]));
}
