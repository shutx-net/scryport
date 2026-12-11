//! The `EVENTS` argument of `dispatch` (doc/phase5.md §6.5 and §7.1).
//!
//! The Debug Adapter checks the shape of the events it receives; this module checks everything
//! the CLI promises on top of it (the field set of every type, the ranges, the key names), so a
//! mistake is a `usage` error before anything is sent. The key names go through the same tables
//! as `scryport key` and are replaced by the canonical name of their keysym.
use crate::x11::keymap;
use serde_json::{Map, Value, json};

/// The most events one `dispatch` carries.
pub const MAX_EVENTS: usize = 64;
/// The longest `text` of a `text` event, in bytes.
pub const MAX_TEXT_BYTES: usize = 4096;
/// The largest wheel step count of a `wheel` event, in either direction.
pub const MAX_WHEEL: i64 = 100;

/// The normalized events of one `dispatch`: objects with `type` first and the fields of their
/// type in the order of doc/phase5.md §6.5. A newtype, so that clap reads one value, not a list.
#[derive(Debug, Clone, PartialEq)]
pub struct Events(pub Vec<Value>);

/// A value that is an integer fitting a signed 32-bit value.
fn int32(i: usize, field: &str, v: &Value) -> Result<i64, String> {
    v.as_i64()
        .filter(|n| i32::try_from(*n).is_ok())
        .ok_or_else(|| format!("event {i}: '{field}' must be an integer within the 32-bit range"))
}

fn string<'a>(i: usize, field: &str, v: &'a Value) -> Result<&'a str, String> {
    v.as_str()
        .ok_or_else(|| format!("event {i}: '{field}' must be a string"))
}

/// The fields of one event type, in output order.
fn fields_of(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "pointer_move" => &["x", "y"],
        "pointer_down" | "pointer_up" => &["x", "y", "button"],
        "wheel" => &["x", "y", "dx", "dy"],
        "key_down" | "key_up" => &["key"],
        "text" => &["text"],
        _ => return None,
    })
}

fn normalize_one(i: usize, v: &Value) -> Result<Value, String> {
    let Some(obj) = v.as_object() else {
        return Err(format!("event {i}: must be a JSON object"));
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Err(format!("event {i}: 'type' must be a string"));
    };
    let Some(fields) = fields_of(kind) else {
        return Err(format!(
            "event {i}: unknown type '{kind}' (pointer_move, pointer_down, pointer_up, wheel, \
             key_down, key_up, text)"
        ));
    };
    if let Some(extra) = obj
        .keys()
        .find(|k| k.as_str() != "type" && !fields.contains(&k.as_str()))
    {
        return Err(format!(
            "event {i}: unknown field '{extra}' for type '{kind}'"
        ));
    }
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    for field in fields {
        let Some(v) = obj.get(*field) else {
            return Err(format!(
                "event {i}: type '{kind}' needs the field '{field}'"
            ));
        };
        let normalized = match *field {
            "x" | "y" => json!(int32(i, field, v)?),
            "dx" | "dy" => {
                let n = int32(i, field, v)?;
                if !(-MAX_WHEEL..=MAX_WHEEL).contains(&n) {
                    return Err(format!(
                        "event {i}: '{field}' must be an integer from -{MAX_WHEEL} to {MAX_WHEEL}"
                    ));
                }
                json!(n)
            }
            "button" => match string(i, field, v)? {
                b @ ("left" | "middle" | "right") => json!(b),
                other => {
                    return Err(format!(
                        "event {i}: unknown button '{other}' (left, middle, right)"
                    ));
                }
            },
            "key" => json!(canonical_key(i, string(i, field, v)?)?),
            "text" => {
                let t = string(i, field, v)?;
                if t.is_empty() {
                    return Err(format!("event {i}: 'text' must not be empty"));
                }
                if t.len() > MAX_TEXT_BYTES {
                    return Err(format!(
                        "event {i}: 'text' is {} bytes, over the limit of {MAX_TEXT_BYTES}",
                        t.len()
                    ));
                }
                if t.contains('\0') {
                    return Err(format!(
                        "event {i}: 'text' must not contain a NUL character"
                    ));
                }
                json!(t)
            }
            other => unreachable!("every field of every type is handled: {other}"),
        };
        out.insert((*field).into(), normalized);
    }
    if kind == "wheel" && out["dx"] == json!(0) && out["dy"] == json!(0) {
        return Err(format!("event {i}: 'dx' and 'dy' must not both be 0"));
    }
    Ok(Value::Object(out))
}

/// The canonical name of the single key `name` (an X keysym name, or the aliases `enter` and
/// `esc`); modifier aliases such as `ctrl` and combinations are not keys here.
fn canonical_key(i: usize, name: &str) -> Result<String, String> {
    keymap::keysym_from_name(name)
        .map(keymap::keysym_name)
        .ok_or_else(|| {
            format!(
                "event {i}: unknown key name '{name}' (use X keysym names such as a, Return, \
                 Escape, Left, F5, Control_L; combinations such as ctrl+s are not keys)"
            )
        })
}

/// Parse and normalize the `EVENTS` argument: one event object, or an array of 1 to 64.
pub fn parse_events(s: &str) -> Result<Events, String> {
    let v: Value = serde_json::from_str(s).map_err(|e| format!("EVENTS is not valid JSON: {e}"))?;
    let list = match v {
        Value::Array(a) => {
            if !(1..=MAX_EVENTS).contains(&a.len()) {
                return Err(format!(
                    "EVENTS holds {} events; it must hold 1 to {MAX_EVENTS}",
                    a.len()
                ));
            }
            a
        }
        obj @ Value::Object(_) => vec![obj],
        _ => {
            return Err("EVENTS must be an event object or an array of 1 to 64 of them".into());
        }
    };
    list.iter()
        .enumerate()
        .map(|(i, e)| normalize_one(i, e))
        .collect::<Result<_, _>>()
        .map(Events)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(s: &str) -> Vec<Value> {
        parse_events(s).unwrap_or_else(|e| panic!("{s}: {e}")).0
    }

    fn err(s: &str) -> String {
        parse_events(s).expect_err(s)
    }

    #[test]
    fn an_object_is_one_event_and_an_array_keeps_its_order() {
        assert_eq!(
            ok(r#"{"type":"pointer_move","x":1,"y":-2}"#),
            [json!({"type": "pointer_move", "x": 1, "y": -2})]
        );
        let v = ok(r#"[{"type":"pointer_down","x":3,"y":4,"button":"left"},
                {"type":"pointer_up","x":3,"y":4,"button":"right"}]"#);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["type"], "pointer_down");
        assert_eq!(v[1]["button"], "right");
    }

    #[test]
    fn fields_come_out_in_a_fixed_order_with_type_first() {
        let v = ok(r#"{"dy":5,"y":2,"dx":-1,"x":1,"type":"wheel"}"#);
        let keys: Vec<&str> = v[0]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["type", "x", "y", "dx", "dy"]);
        assert_eq!(
            v[0],
            json!({"type": "wheel", "x": 1, "y": 2, "dx": -1, "dy": 5})
        );
    }

    #[test]
    fn every_type_with_its_fields_is_accepted() {
        for s in [
            r#"{"type":"pointer_move","x":0,"y":0}"#,
            r#"{"type":"pointer_down","x":0,"y":0,"button":"middle"}"#,
            r#"{"type":"pointer_up","x":-5,"y":2147483647,"button":"left"}"#,
            r#"{"type":"wheel","x":0,"y":0,"dx":0,"dy":1}"#,
            r#"{"type":"wheel","x":0,"y":0,"dx":-100,"dy":100}"#,
            r#"{"type":"key_down","key":"a"}"#,
            r#"{"type":"key_up","key":"Control_L"}"#,
            r#"{"type":"text","text":"éé 日本"}"#,
        ] {
            assert_eq!(ok(s).len(), 1, "{s}");
        }
    }

    #[test]
    fn not_json_and_wrong_shapes_are_errors() {
        assert!(err("nope").contains("not valid JSON"));
        assert!(err("").contains("not valid JSON"));
        assert!(err("3").contains("event object or an array"));
        assert!(err("\"x\"").contains("event object or an array"));
        assert!(err("null").contains("event object or an array"));
        assert!(err("[]").contains("1 to 64"));
        assert!(err("[1]").contains("event 0: must be a JSON object"));
        assert!(err(r#"[{"type":"text","text":"a"}, []]"#).contains("event 1"));
    }

    #[test]
    fn at_most_64_events() {
        let one = r#"{"type":"pointer_move","x":1,"y":1}"#;
        let n = |k: usize| format!("[{}]", vec![one; k].join(","));
        assert_eq!(ok(&n(64)).len(), 64);
        assert!(err(&n(65)).contains("65 events"));
    }

    #[test]
    fn unknown_types_and_missing_or_extra_fields_name_the_event_and_field() {
        assert!(err(r#"{"type":"zoom"}"#).contains("event 0: unknown type 'zoom'"));
        assert!(err(r#"{"x":1}"#).contains("event 0: 'type' must be a string"));
        assert!(err(r#"{"type":5}"#).contains("'type' must be a string"));
        let e = err(r#"[{"type":"text","text":"a"},{"type":"pointer_move","x":1}]"#);
        assert!(e.contains("event 1") && e.contains("'y'"), "{e}");
        let e = err(r#"{"type":"pointer_move","x":1,"y":2,"z":3}"#);
        assert!(
            e.contains("event 0") && e.contains("unknown field 'z'"),
            "{e}"
        );
        let e = err(r#"{"type":"text","text":"a","x":1}"#);
        assert!(e.contains("unknown field 'x'"), "{e}");
        let e = err(r#"{"type":"key_down","key":"a","text":"a"}"#);
        assert!(e.contains("unknown field 'text'"), "{e}");
    }

    #[test]
    fn coordinates_are_32_bit_integers() {
        for bad in [
            r#"{"type":"pointer_move","x":2147483648,"y":0}"#,
            r#"{"type":"pointer_move","x":0,"y":-2147483649}"#,
            r#"{"type":"pointer_move","x":1.5,"y":0}"#,
            r#"{"type":"pointer_move","x":1.0,"y":0}"#,
            r#"{"type":"pointer_move","x":"1","y":0}"#,
            r#"{"type":"pointer_move","x":null,"y":0}"#,
        ] {
            let e = err(bad);
            assert!(e.contains("'x'") || e.contains("'y'"), "{bad}: {e}");
        }
        assert_eq!(
            ok(r#"{"type":"pointer_move","x":-2147483648,"y":2147483647}"#)[0]["x"],
            -2147483648_i64
        );
    }

    #[test]
    fn buttons_are_left_middle_right() {
        for b in ["left", "middle", "right"] {
            ok(&format!(
                r#"{{"type":"pointer_down","x":0,"y":0,"button":"{b}"}}"#
            ));
        }
        for bad in ["Left", "back", "1", ""] {
            let e = err(&format!(
                r#"{{"type":"pointer_down","x":0,"y":0,"button":"{bad}"}}"#
            ));
            assert!(e.contains("unknown button"), "{bad}: {e}");
        }
        assert!(err(r#"{"type":"pointer_down","x":0,"y":0,"button":1}"#).contains("'button'"));
        assert!(err(r#"{"type":"pointer_down","x":0,"y":0}"#).contains("'button'"));
    }

    #[test]
    fn wheel_steps_are_limited_and_not_both_zero() {
        let w = |dx: i64, dy: i64| {
            parse_events(&format!(
                r#"{{"type":"wheel","x":0,"y":0,"dx":{dx},"dy":{dy}}}"#
            ))
        };
        assert!(w(0, 1).is_ok() && w(-1, 0).is_ok() && w(100, -100).is_ok());
        assert!(w(0, 0).unwrap_err().contains("both be 0"));
        assert!(w(101, 0).unwrap_err().contains("-100 to 100"));
        assert!(w(0, -101).unwrap_err().contains("'dy'"));
        assert!(err(r#"{"type":"wheel","x":0,"y":0,"dx":1.5,"dy":0}"#).contains("'dx'"));
        assert!(err(r#"{"type":"wheel","x":0,"y":0,"dx":1}"#).contains("'dy'"));
    }

    #[test]
    fn key_names_are_checked_and_made_canonical() {
        let key = |name: &str| {
            parse_events(&format!(r#"{{"type":"key_down","key":"{name}"}}"#))
                .map(|e| e.0[0]["key"].as_str().unwrap().to_string())
        };
        assert_eq!(key("enter").unwrap(), "Return");
        assert_eq!(key("Enter").unwrap(), "Return");
        assert_eq!(key("Return").unwrap(), "Return");
        assert_eq!(key("esc").unwrap(), "Escape");
        assert_eq!(key("a").unwrap(), "a");
        assert_eq!(key("A").unwrap(), "A");
        assert_eq!(key("5").unwrap(), "5");
        assert_eq!(key("space").unwrap(), "space");
        assert_eq!(key("Left").unwrap(), "Left");
        assert_eq!(key("F5").unwrap(), "F5");
        assert_eq!(key("KP_3").unwrap(), "KP_3");
        assert_eq!(key("Control_L").unwrap(), "Control_L");
        // two names of one keysym give its canonical (first) name
        assert_eq!(key("Page_Up").unwrap(), "Prior");
        assert_eq!(key("Prior").unwrap(), "Prior");
        assert_eq!(key("Page_Down").unwrap(), "Next");
        for bad in [
            "ctrl", "shift", "alt", "super", "ctrl+s", "a+b", "Nope", "", "+", "ab",
        ] {
            let e = key(bad).unwrap_err();
            assert!(
                e.contains("event 0") && e.contains("unknown key name"),
                "{bad}: {e}"
            );
        }
        assert!(err(r#"{"type":"key_down","key":5}"#).contains("'key' must be a string"));
        assert!(err(r#"{"type":"key_up"}"#).contains("'key'"));
    }

    #[test]
    fn text_is_non_empty_without_nul_and_at_most_4096_bytes() {
        assert!(err(r#"{"type":"text","text":""}"#).contains("must not be empty"));
        assert!(err(r#"{"type":"text","text":"a\u0000b"}"#).contains("NUL"));
        assert!(err(r#"{"type":"text","text":3}"#).contains("must be a string"));
        let t = |n: usize| format!(r#"{{"type":"text","text":"{}"}}"#, "a".repeat(n));
        assert!(parse_events(&t(4096)).is_ok());
        assert!(parse_events(&t(4097)).unwrap_err().contains("4097 bytes"));
        // the limit counts bytes, not characters
        let two = format!(r#"{{"type":"text","text":"{}"}}"#, "é".repeat(2049));
        assert!(parse_events(&two).unwrap_err().contains("4098 bytes"));
    }
}
