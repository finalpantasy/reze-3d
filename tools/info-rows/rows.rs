//! Transpose the parts field in full Reze model inventories. All other fields pass through.
use serde_json::{json, Value};
use std::io::{self, Read, Write};

const COLUMNS: [&str; 4] = ["name", "parent", "triangles", "skinned"];
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn valid(row: &[Value]) -> bool {
    row.len() == 4 && row[0].is_string() && (row[1].is_null() || row[1].is_string())
        && row[2].is_u64() && row[3].is_boolean()
}

fn pack(info: &mut Value) -> Result<()> {
    let Some(parts) = info.get("parts").and_then(Value::as_array) else {
        return Err("expected full reze info JSON, compact counts cannot recover names".into())
    };
    // Validate the complete table before replacing the field. A null parent is
    // different from a missing key, and a future field must never be dropped.
    let mut rows = Vec::with_capacity(parts.len());
    for (i, part) in parts.iter().enumerate() {
        let p = part.as_object().ok_or("part must be an object")?;
        if p.len() != COLUMNS.len() || COLUMNS.iter().any(|key| !p.contains_key(*key)) {
            return Err(format!("part {i} has missing or unknown keys").into())
        }
        let row: Vec<Value> = COLUMNS.iter().map(|key| p[*key].clone()).collect();
        if !valid(&row) { return Err(format!("bad value in part {i}").into()) }
        rows.push(Value::Array(row));
    }
    let mut table = json!({"version":1, "columns":COLUMNS, "count":rows.len()});
    table["rows"] = Value::Array(rows);
    info["parts"] = table;
    Ok(())
}

fn expand(info: &mut Value) -> Result<()> {
    let table = info.get("parts").and_then(Value::as_object).ok_or("missing parts table")?;
    if table.len() != 4 || table.get("version") != Some(&json!(1))
        || table.get("columns") != Some(&json!(COLUMNS)) {
        return Err("unsupported inventory schema".into())
    }
    let rows = table.get("rows").and_then(Value::as_array).ok_or("missing rows")?;
    if table.get("count").and_then(Value::as_u64) != Some(rows.len() as u64) {
        return Err("row count mismatch".into())
    }
    // Preserve storage order. A parent may follow its child and names can repeat.
    let mut parts = Vec::with_capacity(rows.len());
    for (i, item) in rows.iter().enumerate() {
        let row = item.as_array().ok_or("expected part row")?;
        if !valid(row) { return Err(format!("row {i} has wrong length or type").into()) }
        parts.push(Value::Object(COLUMNS.into_iter().map(str::to_owned).zip(row.iter().cloned()).collect()));
    }
    info["parts"] = Value::Array(parts);
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let action = match args.as_slice() {
        [] => pack,
        [arg] if arg == "--expand" => expand,
        [arg] if arg == "--help" => {
            println!("reze info MODEL.glb | reze-info-rows\nreze info MODEL.glb | reze-info-rows | reze-info-rows --expand");
            return Ok(())
        }
        _ => return Err("expected no arguments or --expand".into())
    };
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let mut value: Value = serde_json::from_str(input.trim_start_matches('\u{feff}'))?;
    action(&mut value)?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &value)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        let mut v = json!({"parts":[], "clips":[{"name":"lift","seconds":1.5,"channels":1}],
            "warnings":["check both ends","inspect"], "not_checked":["omitted other sweep"],
            "textures":3, "materials":["brass","brass"], "skins":1, "triangles":12,
            "other":{"q":null,"x":0.125,"toggle":false}});
        let root = json!({"name":"A","parent":null,"triangles":0,"skinned":false});
        let mesh = json!({"name":"µ ✈ \"x\"\n\\:|","parent":"A","triangles":12,"skinned":true});
        let empty = json!({"name":"","parent":"","triangles":0,"skinned":false});
        v["parts"] = json!([mesh, root, empty, root]);
        v
    }

    #[test]
    fn preserve_empty_single_and_many() {
        for n in 0..=4 {
            let mut v = fixture();
            v["parts"].as_array_mut().unwrap().truncate(n);
            let before = v.to_string();
            pack(&mut v).unwrap();
            assert_eq!(v["parts"]["count"], n);
            if n > 0 { assert_eq!(v["parts"]["rows"][0][3], true); }
            let mut out: Value = serde_json::from_str(&v.to_string()).unwrap();
            expand(&mut out).unwrap();
            assert_eq!(out.to_string(), before);
        }
    }

    #[test]
    fn reject_missing_or_new_fields_without_mutating_the_input() {
        let mut v = fixture();
        v["parts"][1]["future"] = json!(false);
        let original = v.clone();
        assert!(pack(&mut v).is_err());
        assert_eq!(v, original);
        v["parts"][1].as_object_mut().unwrap().remove("parent");
        assert!(pack(&mut v).is_err());
        v["parts"][1].as_object_mut().unwrap().remove("future");
        assert!(pack(&mut v).is_err());
        assert!(pack(&mut json!({"job":"info","result":{"parts":16}})).is_err());
        assert!(pack(&mut json!({"parts":16})).is_err());
    }

    #[test]
    fn reject_bad_fields_on_input_and_output() {
        for (key,bad) in [("name",json!(0)),("parent",json!(0)),("triangles",json!(-1)),
            ("triangles",json!(3.5)),("skinned",json!(1)),("skinned",json!("true"))] {
            let mut v = fixture();
            let mut alt = v.clone();
            alt["parts"][0][key] = bad.clone();
            assert!(pack(&mut alt).is_err());
            pack(&mut v).unwrap();
            let index = COLUMNS.iter().position(|k| *k == key).unwrap();
            v["parts"]["rows"][0][index] = bad;
            assert!(expand(&mut v).is_err());
        }
    }

    #[test]
    fn reject_bad_headers_short_rows_and_unsupported_versions() {
        for (path, bad) in [("/parts/columns/1",json!("name")),("/parts/columns",json!(["name"])),
            ("/parts/version",json!(2)),("/parts/count",json!(3)),("/parts/rows/2",json!([])),
            ("/parts/rows/3",json!(["b",null,0,false,null])),("/parts/rows",json!([]))] {
            let mut v = fixture();
            pack(&mut v).unwrap();
            *v.pointer_mut(path).unwrap() = bad;
            let original = v.clone();
            assert!(expand(&mut v).is_err());
            assert_eq!(v, original);
        }
    }

    #[test]
    fn no_implicit_reordering_or_graph_inference() {
        let mut v = fixture();
        let n = v["parts"][0]["name"].clone();
        v["parts"][0]["parent"] = n;
        v["parts"][2]["parent"] = json!("absent");
        let old = v.clone();
        pack(&mut v).unwrap();
        assert!(pack(&mut v).is_err());
        expand(&mut v).unwrap();
        assert_eq!(v, old);
        assert!(expand(&mut v).is_err());
    }
}
