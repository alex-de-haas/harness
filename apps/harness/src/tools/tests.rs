use super::*;

#[test]
fn only_profile_skills_participate_in_native_configuration_changes() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    for ids in [json!([a, a]), json!(["../other"]), json!({}), json!([null])] {
        assert!(skill_ids(&json!({"skillIds":ids})).is_err());
    }
    let empty = skill_ids(&json!({})).ok().unwrap();
    let mut binding = json!({"provider":"test","platformSkillId":"c".repeat(64)});
    assert!(same_skills(&binding, &empty));
    let ids = skill_ids(&json!({"skillIds":[b,a]})).ok().unwrap();
    assert!(!same_skills(&binding, &ids));
    binding["skillIds"] = ids.clone();
    assert!(same_skills(&binding, &ids));
    assert!(!same_skills(&binding, &empty));
}
