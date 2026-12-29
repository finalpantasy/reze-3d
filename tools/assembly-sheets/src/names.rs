use super::*;
use std::collections::BTreeMap;

fn tokens(name:&str)->Vec<String>{
    let stem=name.split("_paint_").next().unwrap().trim_end_matches("_paint");
    let mut words=Vec::new();
    for token in stem.split(['_',' ','-']){
        let label=token.trim_end_matches(|c:char|c.is_ascii_digit()).trim_end_matches('.');
        if label.is_empty() || words.iter().any(|word:&String|word.eq_ignore_ascii_case(label)){continue}
        words.push(label.to_string());
    }
    words
}
fn common(names:&[&str])->String{
    let mut words=tokens(names[0]);
    for other in &names[1..]{
        let other=tokens(other);
        words.retain(|word|other.iter().any(|w|w.eq_ignore_ascii_case(word)));
    }
    let mut name=words.join(" ");
    if name.is_empty(){name="Component".into()}
    if let Some(c)=name.get_mut(..1){c.make_ascii_uppercase()}
    name
}
fn compact(name:&str)->String{
    if name.chars().count()>21{format!("{}…",name.chars().take(20).collect::<String>())}else{name.to_owned()}
}

pub fn index(parts:&[Part],groups:&BTreeMap<usize,Vec<usize>>)->BTreeMap<usize,String>{
    let mut labels=BTreeMap::new();
    let mut sizes=BTreeMap::new();
    for (&id,members) in groups{
        let p=&parts[members[0]];
        let names=members.iter().map(|&i|parts[i].name.as_str()).collect::<Vec<_>>();
        let mut name=common(&names);
        let mut sides=(p.size()*1000.).to_array();
        sides.sort_by(f64::total_cmp);
        if name.eq_ignore_ascii_case("bolts") && groups.values().filter(|ids|
            parts[ids[0]].name.to_lowercase().starts_with("bolts")).count()>1{
            let shape=if sides[2]>sides[1]*1.6{"shaft"}else if sides[0]<sides[2]*0.15{"washer"}else{"head"};
            name=format!("Bolt {shape}");
        }else if members.len()>1 && name.split_whitespace().count()==1 &&
            sides[0]<sides[2]*0.25 && sides[1]>=sides[2]*0.97 && !name.to_lowercase().contains("washer"){
            // Only state dimensions. Circular bounds may hide a bore.
            name=format!("{name} {:.1} × {:.1} mm",sides[2],sides[0]);
        }
        sizes.insert(id,format!("{:.1}×{:.1}",sides[2],sides[0]));
        labels.insert(id,compact(&name));
    }
    let initial=labels.clone();
    for (&id,label) in &mut labels{
        let same=initial.iter().filter(|(_,other)|**other==*label).map(|(&n,_)|n).collect::<Vec<_>>();
        if same.len()>1{
            let hint=if same.iter().filter(|&&n|sizes[&n]==sizes[&id]).count()>1{
                format!("#{id:02}")
            }else{format!("{} mm",sizes[&id])};
            let left=label.chars().take(20usize.saturating_sub(hint.len())).collect::<String>();
            *label=format!("{left} {hint}");
        }
    }
    labels
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn location_tokens_are_not_group_names(){
        assert_eq!(common(&["spool_left_lower","spool_right_upper"]),"Spool");
        assert_eq!(common(&["washer_xn_zn","washer_xp_zp"]),"Washer");
        assert_eq!(common(&["button_left_cap"]),"Button left cap");
        assert_eq!(common(&["Steel head.001","Steel head.002"]),"Steel head");
    }
}
