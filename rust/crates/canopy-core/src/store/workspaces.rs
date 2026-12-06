//! Workspace membership and appearance in config.json (core/store.ts).
use super::with_config_at;
use serde_json::{Value, json};

pub fn effective_primary(ws: &Value) -> Option<&str> {
    ws["primary"].as_str().or_else(|| ws["repos"][0].as_str())
}

fn change(
    dir: &str,
    edit: impl FnOnce(&mut Vec<Value>) -> Result<(), String>,
) -> Result<Value, String> {
    with_config_at(dir, |cfg| {
        let list = cfg["workspaces"]
            .as_array_mut()
            .expect("normalized workspaces");
        edit(list)?;
        Ok(cfg["workspaces"].clone())
    })
}

pub fn upsert(dir: &str, name: Option<&Value>, repos: &[String]) -> Result<Value, String> {
    change(dir, |list| {
        let ws = match list.iter_mut().find(|w| w.get("name") == name) {
            Some(ws) => ws,
            None => {
                let mut ws = json!({});
                if let Some(name) = name {
                    ws["name"] = name.clone();
                }
                ws["repos"] = json!([]);
                list.push(ws);
                list.last_mut().unwrap()
            }
        };
        let members = ws["repos"].as_array_mut().expect("normalized members");
        let mut seen = std::collections::HashSet::new();
        members.retain(|member| seen.insert(member.as_str().unwrap().to_owned()));
        for repo in repos {
            if seen.insert(repo.clone()) {
                members.push(json!(repo));
            }
        }
        Ok(())
    })
}

pub fn remove(dir: &str, name: Option<&Value>, repo: Option<&str>) -> Result<Value, String> {
    change(dir, |list| {
        if let Some(repo) = repo.filter(|p| !p.is_empty()) {
            if let Some(ws) = list.iter_mut().find(|w| w.get("name") == name) {
                ws["repos"].as_array_mut().unwrap().retain(|p| p != repo);
                if ws["primary"] == repo {
                    ws.as_object_mut().unwrap().shift_remove("primary");
                }
            }
        } else {
            list.retain(|w| w.get("name") != name);
        }
        Ok(())
    })
}

pub fn set_look(
    dir: &str,
    name: &str,
    primary: Option<&Value>,
    color: Option<&Value>,
) -> Result<Value, String> {
    change(dir, |list| {
        let ws = list
            .iter_mut()
            .find(|w| w["name"] == name)
            .ok_or("unknown workspace")?;
        if let Some(p) = primary.filter(|p| !p.is_null())
            && !ws["repos"].as_array().unwrap().contains(p)
        {
            return Err(format!("not a member of {name}"));
        }
        for (key, value) in [("primary", primary), ("color", color)] {
            match value {
                Some(Value::Null) => {
                    ws.as_object_mut().unwrap().shift_remove(key);
                }
                Some(v) => ws[key] = v.clone(),
                None => {}
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_and_look_survive_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_str().unwrap();
        let name = json!("look");
        let paths = ["/a".into(), "/b".into(), "/a".into()];
        let list = upsert(dir, Some(&name), &paths).unwrap();
        assert_eq!(effective_primary(&list[0]), Some("/a"));
        let list = set_look(dir, "look", Some(&json!("/b")), Some(&json!("rust"))).unwrap();
        assert_eq!(effective_primary(&list[0]), Some("/b"));
        let list = upsert(dir, Some(&name), &["/c".into(), "/b".into()]).unwrap();
        assert_eq!(
            list[0],
            json!({"name":"look","repos":["/a","/b","/c"],"primary":"/b","color":"rust"})
        );
        assert_eq!(
            set_look(dir, "look", Some(&json!("/zzz")), None).unwrap_err(),
            "not a member of look"
        );
        assert_eq!(
            set_look(dir, "nope", None, None).unwrap_err(),
            "unknown workspace"
        );
        let list = set_look(dir, "look", None, Some(&Value::Null)).unwrap();
        assert_eq!(list[0].get("color"), None);
        assert_eq!(effective_primary(&list[0]), Some("/b"));
        let list = remove(dir, Some(&name), Some("/b")).unwrap();
        assert_eq!(list[0], json!({"name":"look","repos":["/a","/c"]}));
        assert_eq!(remove(dir, Some(&name), None).unwrap(), json!([]));
        assert_eq!(effective_primary(&json!({"repos":[]})), None);
    }
}
