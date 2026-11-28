//! The part of `src/core/sweepstore.ts` the flow records read: a run's
//! equip as it was written (`parseEquip`), which a card flow keeps and its
//! record carries. The sweep's own store is not ported yet.

use serde_json::{Map, Value, json};

/// `AGENT_EFFORTS` in types.ts.
pub const AGENT_EFFORTS: &[&str] = &["default", "low", "medium", "high", "xhigh", "max", "ultra"];

fn strings(v: Option<&Value>) -> Option<&Vec<Value>> {
    v.and_then(Value::as_array)
        .filter(|a| a.iter().all(Value::is_string))
}

/// `parseEquip()`: the equip rebuilt in its own key order, `pluginsOff`
/// only when it is a list of strings, or None for one of another shape.
pub fn parse_equip(v: &Value) -> Option<Value> {
    let o = v.as_object()?;
    let loadout = o.get("loadout").filter(|x| x.is_string())?;
    let model = o.get("model").filter(|x| x.is_string())?;
    let effort = o
        .get("effort")
        .filter(|x| x.as_str().is_some_and(|e| AGENT_EFFORTS.contains(&e)))?;
    let skills = strings(o.get("skills"))?;
    let mcp = strings(o.get("mcp"))?;
    let off = o.get("off").filter(|x| x.is_number())?;
    let mut out = Map::new();
    out.insert("loadout".into(), loadout.clone());
    out.insert("model".into(), model.clone());
    out.insert("effort".into(), effort.clone());
    out.insert("skills".into(), json!(skills));
    out.insert("mcp".into(), json!(mcp));
    out.insert("off".into(), off.clone());
    if let Some(p) = strings(o.get("pluginsOff")) {
        out.insert("pluginsOff".into(), json!(p));
    }
    Some(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_equip_is_rebuilt_in_its_own_order_and_a_wrong_one_is_none() {
        let equip = json!({ "off": 2, "loadout": "quick", "model": "haiku", "effort": "low", "skills": ["a"], "mcp": ["probe"], "extra": 1 });
        assert_eq!(
            serde_json::to_string(&parse_equip(&equip).unwrap()).unwrap(),
            r#"{"loadout":"quick","model":"haiku","effort":"low","skills":["a"],"mcp":["probe"],"off":2}"#
        );
        let with = json!({ "loadout": "q", "model": "m", "effort": "max", "skills": [], "mcp": [], "off": 0, "pluginsOff": ["p"] });
        assert_eq!(parse_equip(&with).unwrap()["pluginsOff"], json!(["p"]));
        for bad in [
            json!({ "loadout": "q", "model": "m", "effort": "loud", "skills": [], "mcp": [], "off": 0 }),
            json!({ "loadout": "q", "model": "m", "effort": "low", "skills": [], "mcp": "probe", "off": 0 }),
            json!({ "loadout": "q", "model": "m", "effort": "low", "skills": [], "mcp": [], "off": "2" }),
            json!("quick"),
            Value::Null,
        ] {
            assert_eq!(parse_equip(&bad), None);
        }
    }
}
