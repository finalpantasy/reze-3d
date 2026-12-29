//! Dimension schematic based on the same projection as the corresponding
//! detail pair. Leaders on the assembly stay legible even for short moves.
use super::*;

pub fn inset(row:&Row,cam:&Camera)->String {
    let (Some(a),Some(b),Some(distance))=(row.old,row.new,row.data["distance_mm"].as_f64()) else {return String::new()};
    let delta=b.center-a.center;
    let (p,q)=(cam.xy(a.center),cam.xy(b.center));
    let projected=(p-q).truncate().length();
    let label=if projected<1.{"along sight line"}else{"center travel"};
    let axis=if delta.x.abs()>=delta.y.abs().max(delta.z.abs()){"X"}else if delta.y.abs()>=delta.z.abs(){"Y"}else{"Z"};
    let span=projected.clamp(24.,120.);
    let (x,y)=(95.-span*0.5,95.+span*0.5);
    let sx=if delta[match axis{"X"=>0,"Y"=>1,_=>2}]<0.{"−"}else{"+"};
    format!("<svg viewBox='0 0 440 50' aria-label='Travel dimension' style='max-width:540px;margin:auto'>
        <path fill='none' stroke='#526f80' d='M{x} 9v32 M{y} 9v32 M{x} 25H{y}'/>
        <path fill='#ac3a19' d='M{x} 25l8 -4v8Z M{y} 25l-8 -4v8Z'/>
        <text x='180' y='22' fill='#173249' font-size='16' font-weight='bold'>{distance:.3} mm · {sx}{axis} dominant</text>
        <text x='180' y='40' fill='#496777' font-size='12'>{label} · schematic</text></svg>")
}
