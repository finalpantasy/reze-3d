//! A small 32-bit .blend with two Principled nodes and two material outputs.
//! It describes its own fields, so these tests exercise the reader without Blender.
use reze_io::{load, Model};

fn words(s: &str) -> [u32; 8] {
    let mut bytes = [0; 32];
    bytes[..s.len()].copy_from_slice(s.as_bytes());
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
}

fn dna() -> Vec<u32> {
    type Layout<'a> = (&'a str, u16, &'a [(u16, &'a str)]);
    let types: &[Layout] = &[
        ("char", 1, &[]),
        ("int", 4, &[]),
        ("float", 4, &[]),
        ("ListBase", 8, &[(1, "*first"), (1, "*last")]),
        ("Object", 8, &[(1, "type"), (5, "*data")]),
        (
            "Mesh",
            32,
            &[
                (1, "totcol"),
                (6, "**mat"),
                (25, "ldata"),
                (1, "totvert"),
                (1, "totloop"),
                (1, "totpoly"),
                (1, "*poly_offset_indices"),
            ],
        ),
        (
            "Material",
            20,
            &[
                (1, "use_nodes"),
                (2, "r"),
                (2, "g"),
                (2, "b"),
                (7, "*nodetree"),
            ],
        ),
        ("bNodeTree", 48, &[(3, "nodes"), (3, "links"), (16, "id")]),
        (
            "bNode",
            64,
            &[
                (8, "*next"),
                (8, "*prev"),
                (0, "idname[32]"),
                (1, "flag"),
                (1, "custom1"),
                (3, "inputs"),
                (14, "*id"),
                (18, "*storage"),
            ],
        ),
        (
            "bNodeSocket",
            76,
            &[
                (9, "*next"),
                (9, "*prev"),
                (0, "identifier[32]"),
                (10, "*default_value"),
                (0, "name[32]"),
            ],
        ),
        ("bNodeSocketValueRGBA", 16, &[(2, "value[4]")]),
        (
            "bNodeLink",
            24,
            &[
                (11, "*next"),
                (11, "*prev"),
                (8, "*fromnode"),
                (9, "*tosock"),
                (1, "flag"),
                (9, "*fromsock"),
            ],
        ),
        ("RenderData", 32, &[(0, "engine[32]")]),
        ("Scene", 32, &[(12, "r")]),
        (
            "Image",
            72,
            &[
                (16, "id"),
                (15, "*packedfile"),
                (17, "colorspace_settings"),
                (1, "alpha_mode"),
            ],
        ),
        ("PackedFile", 8, &[(1, "size"), (0, "*data")]),
        ("ID", 32, &[(0, "name[32]")]),
        ("ColorManagedColorspaceSettings", 32, &[(0, "name[32]")]),
        ("NodeCombSepColor", 4, &[(1, "mode")]),
        ("bNodeSocketValueFloat", 4, &[(2, "value")]),
        (
            "NodeShaderMix",
            12,
            &[(1, "data_type"), (1, "blend_type"), (1, "clamp_result")],
        ),
        (
            "NodeShaderNormalMap",
            36,
            &[(1, "space"), (0, "uv_map[32]")],
        ),
        ("NodeShaderUVMap", 32, &[(0, "uv_map[32]")]),
        ("bNodeSocketValueVector", 12, &[(2, "value[3]")]),
        ("NodeTexImage", 8, &[(1, "extension"), (1, "interpolation")]),
        ("CustomData", 8, &[(26, "*layers"), (1, "totlayer")]),
        (
            "CustomDataLayer",
            44,
            &[
                (1, "type"),
                (0, "name[32]"),
                (1, "active_rnd"),
                (0, "*data"),
            ],
        ),
    ];
    let mut b = b"SDNA".to_vec();
    for (label, fields) in [
        (
            b"NAME",
            types
                .iter()
                .flat_map(|t| t.2.iter().map(|f| f.1))
                .collect::<Vec<_>>(),
        ),
        (b"TYPE", types.iter().map(|t| t.0).collect()),
    ] {
        b.extend(label);
        b.extend((fields.len() as u32).to_le_bytes());
        for f in fields {
            b.extend(f.as_bytes());
            b.push(0);
        }
        b.resize(b.len().next_multiple_of(4), 0);
    }
    b.extend(b"TLEN");
    b.extend(types.iter().flat_map(|t| t.1.to_le_bytes()));
    b.resize(b.len().next_multiple_of(4), 0);
    b.extend(b"STRC");
    b.extend(((types.len() - 3) as u32).to_le_bytes());
    let mut name = 0u16;
    for (k, (_, _, fields)) in types.iter().enumerate().skip(3) {
        b.extend((k as u16).to_le_bytes());
        b.extend((fields.len() as u16).to_le_bytes());
        for &(ty, _) in *fields {
            b.extend(ty.to_le_bytes());
            b.extend(name.to_le_bytes());
            name += 1;
        }
    }
    b.chunks_exact(4)
        .map(|chunk| u32::from_le_bytes(chunk.try_into().unwrap()))
        .collect()
}

const FIRST: [f32; 4] = [0.87, 0.13, 0.044, 1.];
const SECOND: [f32; 4] = [0.057, 0.37, 0.48, 1.];
const VIEWPORT: [f32; 4] = [0.14, 0.15, 0.16, 1.];

#[derive(Clone, Copy, Debug)]
enum Math {
    Quarter,
    ReversedZero,
    Add,
    OutOfRange,
    NonFinite,
    Muted,
    BothLinked,
}

#[derive(Clone, Copy, Debug)]
enum Occlusion {
    Packed,
    Direct,
    Legacy,
    Scaled,
    Reversed,
    Zero,
    Black,
    WrongGroup,
    WrongInput,
    Muted,
    Blue,
}

#[derive(Clone, Copy, Debug)]
enum Channels {
    Rgb,
    ClipCanonical,
    LegacyRgb,
    Swapped,
    GreenOnly,
    DirectRough,
    DirectMetal,
    DirectAlpha,
    Pair,
    PairDims,
    PairSampler,
    Hsv,
    Muted,
    SrgbImage,
    Scaled(Math),
    Ambient(Occlusion),
}

#[derive(Clone, Copy, Debug)]
enum Tint {
    Color,
    Legacy,
    Reversed,
    Half,
    ReversedHalf,
    Add,
    Clamped,
    BothLinked,
    LinkedFactor,
    WrongChannel,
    NonColor,
}

#[derive(Clone, Copy, Debug)]
enum Cutout {
    Plain,
    Scaled,
    Zero,
    Muted,
    Inverted,
    GreaterThan,
    Negative,
    Dynamic,
}

#[derive(Clone, Copy, Debug)]
enum Alpha {
    Paired,
    ClipPaired,
    ClipRoughness,
    ClipOpaqueRoughness,
    LowDefault,
    ChannelPacked,
    Premultiplied,
    OtherImage,
    WrongOutput,
    MutedLink,
    Ignored,
    Scaled,
    ScaledIgnored,
    Tint(Tint),
    Cutout(Cutout),
}

#[derive(Clone, Copy, Debug)]
enum Normal {
    Named,
    Low,
    Zero,
    Boost,
    Muted,
    Object,
    AlternateUv,
    Linked,
    Srgb,
    Bump,
    BumpZero,
    BumpSurface,
    BumpInverted,
    MirrorTile,
    MirrorCross,
    BumpRed,
    BumpMultiplied,
    BumpNegative,
    Layered,
    LayerZero,
    LayerSmall,
}

#[derive(Clone, Copy, Debug)]
enum Mapping {
    Point,
    Chain,
    ChainZero,
    VectorMath(u32, u32),
    ChainInverse,
    ChainShear,
    Cycle,
    Named,
    Rendered,
    Tilted,
    Overflow,
    Invalid,
    Muted,
    Dynamic,
    AlternateUv,
    Inverse,
    InverseUniform,
    InverseReflection,
    InverseAxes,
    InverseShear,
    InverseZero,
    Vector,
    Normalized,
}

#[derive(Clone, Copy, Debug)]
enum Coat {
    Modern,
    Legacy,
    Gloss,
    Glow,
    Off,
    Tinted,
    CustomIor,
    LinkedWeight,
    LinkedRough,
    LinkedNormal,
    Invalid,
}

enum Feed {
    Transfer(&'static str, u32),
    Sampled(u32, u32),
    Mapped(Mapping),
    NormalMap(Normal),
    Second,
    Coated(Coat),
    Disconnected,
    Cycle,
    Muted,
    Packed(Option<i32>),
    Split(Channels),
    Opacity(Alpha),
}

fn material(case: &str, engine: &str, targets: [u32; 2], active: usize, feed: Feed) -> Model {
    let mut file = b"BLENDER_v403".to_vec();
    let mut block = |tag: &[u8; 4], id: u32, ty: u32, data: &[u32]| {
        // Only the glTF group needs a name on its tree and sockets.
        let padding = match (ty, data.len()) {
            (5, 4) => 16,
            (7, 4) | (9, 11) => 32,
            _ => 0,
        };
        let count = if ty == 26 {
            (data.len() / 11) as u32
        } else {
            1
        };
        file.extend(tag);
        file.extend(
            [data.len() as u32 * 4 + padding, id, ty - 3, count]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        file.extend(data.iter().flat_map(|v| v.to_le_bytes()));
        file.resize(file.len() + padding as usize, 0);
    };
    block(b"SC\0\0", 100, 13, &words(engine));
    block(b"OB\0\0", 200, 4, &[1, 300]);
    let layered = matches!(
        feed,
        Feed::NormalMap(Normal::Layered | Normal::LayerZero | Normal::LayerSmall)
    );
    let bump_surface = layered
        || matches!(
            feed,
            Feed::NormalMap(
                Normal::BumpSurface
                    | Normal::BumpInverted
                    | Normal::MirrorTile
                    | Normal::MirrorCross
                    | Normal::BumpRed
                    | Normal::BumpMultiplied
                    | Normal::BumpNegative
            )
        );
    if matches!(
        feed,
        Feed::Mapped(Mapping::Named | Mapping::Rendered) | Feed::NormalMap(Normal::Named)
    ) {
        let render = u32::from(!matches!(feed, Feed::Mapped(Mapping::Named)));
        // Both meshes share this material, but the UV order is reversed.
        block(b"OB\0\0", 220, 4, &[1, 320]);
        for (mesh, layers, names) in [
            (300, 20000, ["Paint", "Detail"]),
            (320, 20100, ["Detail", "Paint"]),
        ] {
            block(b"ME\0\0", mesh, 5, &[1, mesh + 100, layers, 2]);
            block(b"DATA", mesh + 100, 3, &[500, 0]);
            let mut data = Vec::new();
            for name in names {
                data.push(49);
                data.extend(words(name));
                data.extend([render, 0]);
            }
            block(b"DATA", layers, 26, &data);
        }
    } else if bump_surface {
        block(b"ME\0\0", 300, 5, &[1, 400, 20000, 3, 3, 3, 1, 20500]);
        block(b"DATA", 400, 3, &[500, 0]);
        let mut layers = Vec::new();
        for (kind, name, address) in [
            (48, "position", 20200),
            (11, ".corner_vert", 20300),
            (49, "UVMap", 20400),
        ] {
            layers.push(kind);
            layers.extend(words(name));
            layers.extend([0, address]);
        }
        block(b"DATA", 20000, 26, &layers);
        let one = 1.0f32.to_bits();
        block(b"DATA", 20200, 3, &[0, 0, 0, one, 0, 0, 0, one, 0]);
        block(b"DATA", 20300, 3, &[0, 1, 2]);
        let u = match feed {
            Feed::NormalMap(Normal::MirrorTile) => 1.0_f32,
            Feed::NormalMap(Normal::MirrorCross) => 0.5,
            _ => 0.,
        };
        block(
            b"DATA",
            20400,
            3,
            &[u, 0., u + 1., 0., u, 1.].map(f32::to_bits),
        );
        block(b"DATA", 20500, 3, &[0, 3]);
    } else {
        block(b"ME\0\0", 300, 5, &[1, 400, 0, 0]);
        block(b"DATA", 400, 3, &[500, 0]);
    }

    let [r, g, b, _] = VIEWPORT.map(f32::to_bits);
    block(b"MA\0\0", 500, 6, &[1, r, g, b, 600]);
    let coated = matches!(feed, Feed::Coated(_));
    let coat_link = match feed {
        Feed::Coated(Coat::LinkedWeight) => Some(18000),
        Feed::Coated(Coat::LinkedRough) => Some(18100),
        Feed::Coated(Coat::LinkedNormal) => Some(18400),
        _ => None,
    };
    let split = matches!(feed, Feed::Split(_));
    let opacity = matches!(feed, Feed::Opacity(_));
    let packed = split
        || opacity
        || matches!(
            feed,
            Feed::Packed(_)
                | Feed::NormalMap(_)
                | Feed::Mapped(_)
                | Feed::Sampled(..)
                | Feed::Transfer(..)
        );
    let (last_node, last_link) = if split {
        (1700, 4800)
    } else if opacity {
        (1600, 4600)
    } else if coat_link.is_some() {
        (1400, 18700)
    } else if packed {
        (1600, 4500)
    } else {
        (1400, 4200)
    };
    let tint = match feed {
        Feed::Opacity(Alpha::Tint(mode)) => Some(mode),
        _ => None,
    };
    let ao = match feed {
        Feed::Split(Channels::Ambient(mode)) => Some(mode),
        _ => None,
    };
    let strength = matches!(
        ao,
        Some(Occlusion::Scaled | Occlusion::Reversed | Occlusion::Zero | Occlusion::Black)
    );
    let mix_node = if tint.is_some() || strength { 1900 } else { 0 };
    let cutout = match feed {
        Feed::Opacity(Alpha::Cutout(kind)) => Some(kind),
        _ => None,
    };
    let (clip_node, clip_link, alpha_socket) = if cutout.is_some() {
        (11000, 5400, 11100)
    } else {
        (0, 0, 2900)
    };
    let math = match feed {
        Feed::Split(Channels::Scaled(op)) => Some(op),
        Feed::Opacity(Alpha::Cutout(Cutout::Scaled)) => Some(Math::Quarter),
        Feed::Opacity(Alpha::Scaled | Alpha::ScaledIgnored | Alpha::Tint(_)) => Some(Math::Quarter),
        _ => None,
    };
    // Insert one Math node between the image (or its green channel) and the BSDF.
    let (math_node, math_link) = if math.is_some() { (1800, 4900) } else { (0, 0) };
    let after_split = if ao.is_some() { 1800 } else { math_node };
    let last_node = last_node.max(after_split).max(mix_node);
    let last_link = match math {
        Some(Math::BothLinked) => 5100,
        Some(_) => math_link,
        None => last_link,
    };
    let last_link = match tint {
        Some(Tint::BothLinked | Tint::LinkedFactor) => 5300,
        Some(_) => 5200,
        None => last_link,
    };
    let last_link = if strength {
        5200
    } else if ao.is_some() {
        4900
    } else {
        last_link
    };
    let (last_node, last_link) = match cutout {
        Some(Cutout::Dynamic) => (12000, 5600),
        Some(_) => (12000, 5500),
        None => (last_node, last_link),
    };
    let chained = matches!(
        feed,
        Feed::Mapped(
            Mapping::Chain
                | Mapping::ChainZero
                | Mapping::ChainInverse
                | Mapping::ChainShear
                | Mapping::Cycle
        )
    );
    let (last_node, last_link) = match feed {
        _ if chained => (30000, 30900),
        Feed::Mapped(Mapping::Dynamic | Mapping::VectorMath(_, 4)) => (15000, 15900),
        Feed::Mapped(_) => (15000, 16000),
        Feed::NormalMap(Normal::BumpRed | Normal::BumpMultiplied | Normal::BumpNegative) => {
            (14000, 5800)
        }
        _ if layered => (14000, 5900),
        Feed::NormalMap(Normal::Linked) => (13000, 5800),
        Feed::NormalMap(_) => (13000, 5700),
        _ => (last_node, last_link),
    };
    block(b"NT\0\0", 600, 7, &[1000, last_node, 4000, last_link]);
    for (i, ty) in [
        "ShaderNodeBsdfPrincipled",
        "ShaderNodeBsdfPrincipled",
        "ShaderNodeOutputMaterial",
        "ShaderNodeOutputMaterial",
        "NodeReroute",
    ]
    .iter()
    .enumerate()
    {
        let at = 1000 + 100 * i as u32;
        let mut node = vec![
            if at == last_node { 0 } else { at + 100 },
            if i == 0 { 0 } else { at - 100 },
        ];
        node.extend(words(ty));
        let input = at + 1000;
        node.extend([
            if i == 2 + active { 64 } else { 0 },
            if matches!(i, 2 | 3) {
                targets[i - 2]
            } else {
                0
            },
            input,
            if split && i == 1 {
                3300
            } else if opacity && i == 1 {
                2900
            } else if coated && i == 1 {
                18600
            } else if packed && i == 1 {
                2800
            } else {
                input
            },
            0,
            0,
        ]);
        block(b"DATA", at, 8, &node);
        let mut socket = vec![
            if packed && i == 1 {
                2700
            } else if coated && i == 1 {
                18000
            } else {
                0
            },
            0,
        ];
        socket.extend(words(match i {
            0 | 1 => "Base Color",
            2 | 3 => "Surface",
            _ => "Input",
        }));
        socket.push(if i < 2 { input + 1000 } else { 0 });
        block(b"DATA", input, 9, &socket);
    }
    block(b"DATA", 3000, 10, &FIRST.map(f32::to_bits));
    block(b"DATA", 3100, 10, &SECOND.map(f32::to_bits));
    if let Feed::Coated(mode) = feed {
        use Coat::*;
        let (coat, rough) = if matches!(mode, Legacy) {
            ("Clearcoat", "Clearcoat Roughness")
        } else {
            ("Coat Weight", "Coat Roughness")
        };
        let inputs = [
            (18000, coat, 19000),
            (18100, rough, 19100),
            (18200, "Coat IOR", 19200),
            (18300, "Coat Tint", 19300),
            (18400, "Coat Normal", 0),
            (18500, "Emission Color", 19500),
            (18600, "Emission Strength", 19600),
        ];
        for (at, label, value) in inputs {
            let mut s = vec![
                if at == 18600 { 0 } else { at + 100 },
                if at == 18000 { 2100 } else { at - 100 },
            ];
            s.extend(words(label));
            s.push(value);
            block(b"DATA", at, 9, &s);
        }
        let weight = match mode {
            Off => 0.,
            Gloss => 1.,
            Invalid => f32::NAN,
            _ => 0.75,
        };
        let roughness = if matches!(mode, Gloss) { 0. } else { 0.25 };
        let ior = if matches!(mode, CustomIor) { 1.8 } else { 1.5 };
        let strength = if matches!(mode, Glow) { 4. } else { 0. };
        for (at, v) in [
            (19000, weight),
            (19100, roughness),
            (19200, ior),
            (19600, strength),
        ] {
            block(b"DATA", at, 19, &[v.to_bits()]);
        }
        let tint = if matches!(mode, Tinted) {
            [0.7, 1., 1., 1.]
        } else {
            [1.; 4]
        };
        block(b"DATA", 19300, 10, &tint.map(f32::to_bits));
        block(b"DATA", 19500, 10, &[1., 0.5, 0., 1.].map(f32::to_bits));
        if let Some(to) = coat_link {
            block(b"DATA", 18700, 11, &[0, 4200, 1000, to, 2, 0]);
        }
    }
    // Output one sees FIRST. Output two follows a reroute to source.
    block(b"DATA", 4000, 11, &[4100, 0, 1000, 2200, 2, 0]);
    block(b"DATA", 4100, 11, &[4200, 4000, 1400, 2300, 2, 0]);
    let (source, flags) = match feed {
        Feed::Second
        | Feed::Coated(_)
        | Feed::Packed(_)
        | Feed::Split(_)
        | Feed::Opacity(_)
        | Feed::NormalMap(_)
        | Feed::Mapped(_)
        | Feed::Sampled(..)
        | Feed::Transfer(..) => (1100, 2),
        Feed::Disconnected => (0, 2),
        Feed::Cycle => (1400, 2),
        Feed::Muted => (1100, 18),
    };
    block(
        b"DATA",
        4200,
        11,
        &[
            if packed {
                4300
            } else if coat_link.is_some() {
                18700
            } else {
                0
            },
            4100,
            source,
            2400,
            flags,
            0,
        ],
    );
    if packed {
        let after_image = if matches!(feed, Feed::Mapped(_)) {
            14000
        } else if matches!(feed, Feed::NormalMap(_)) {
            13000
        } else if split {
            1700
        } else if math.is_some() {
            math_node
        } else {
            clip_node
        };
        for (at, next, image) in [(1500, 1600, 6000), (1600, after_image, 6100)] {
            let mut node = vec![next, at - 100];
            node.extend(words("ShaderNodeTexImage"));
            let vector = if at == 1500 && matches!(feed, Feed::Mapped(_)) {
                14100
            } else {
                0
            };
            let (image, storage) = if let Feed::Sampled(extension, interpolation) = feed {
                // Two lookups of the same packed picture. The normal input uses mirror with linear filtering.
                let settings = if at == 1500 {
                    [extension, interpolation]
                } else {
                    [3, 0]
                };
                block(b"DATA", at + 16000, 24, &settings);
                (6000, at + 16000)
            } else if matches!(
                feed,
                Feed::NormalMap(Normal::MirrorTile | Normal::MirrorCross)
            ) && at == 1600
            {
                block(b"DATA", at + 16000, 24, &[3, 0]);
                (image, at + 16000)
            } else if matches!(
                feed,
                Feed::Opacity(
                    Alpha::ClipPaired | Alpha::ClipRoughness | Alpha::ClipOpaqueRoughness
                )
            ) && at == 1500
            {
                block(b"DATA", at + 16000, 24, &[2, 0]);
                (image, at + 16000)
            } else if matches!(feed, Feed::Split(Channels::ClipCanonical)) && at == 1600 {
                block(b"DATA", at + 16000, 24, &[2, 1]);
                (image, at + 16000)
            } else if matches!(feed, Feed::Split(Channels::PairSampler)) && at == 1600 {
                block(b"DATA", at + 16000, 24, &[1, 0]);
                (image, at + 16000)
            } else if matches!(feed, Feed::Transfer(..)) {
                (6000, 0)
            } else {
                (image, 0)
            };
            node.extend([0, 0, vector, vector, image, storage]);
            block(b"DATA", at, 8, &node);
        }
        for (at, next, prev, label) in [
            (2700, 2800, 2100, "Emission Color"),
            (
                2800,
                if split {
                    3200
                } else if opacity {
                    2900
                } else {
                    0
                },
                2700,
                "Normal",
            ),
        ] {
            let mut socket = vec![next, prev];
            socket.extend(words(label));
            socket.push(0);
            block(b"DATA", at, 9, &socket);
        }
        let (color, output) = match (tint, opacity) {
            (Some(_), _) => (1900, 9700),
            (None, true) => (1500, 3700),
            _ => (1500, 0),
        };
        block(b"DATA", 4300, 11, &[4400, 4200, color, 2100, 2, output]);
        block(b"DATA", 4400, 11, &[4500, 4300, color, 2700, 2, output]);
        if let Feed::Mapped(mode) = feed {
            use Mapping::*;
            // UV Map -> Mapping -> the texture shared by Base Color and Emission.
            let mut uv = vec![15000, 1600];
            uv.extend(words("ShaderNodeUVMap"));
            uv.extend([0, 0, 0, 0, 0, 14300]);
            block(b"DATA", 14000, 8, &uv);
            block(
                b"DATA",
                14300,
                22,
                &words(match mode {
                    AlternateUv | Named => "Detail",
                    Rendered => "",
                    _ => "UVMap",
                }),
            );
            let mut map = vec![if chained { 30000 } else { 0 }, 14000];
            let math = matches!(mode, VectorMath(..));
            map.extend(words(if math {
                "ShaderNodeVectorMath"
            } else {
                "ShaderNodeMapping"
            }));
            let muted = if matches!(mode, Muted) { 512 } else { 0 };
            map.extend([
                muted,
                match mode {
                    Inverse | InverseUniform | InverseReflection | InverseAxes | InverseShear
                    | InverseZero => 1,
                    Vector => 2,
                    VectorMath(op, _) => op,
                    Normalized => 3,
                    _ => 0,
                },
                15100,
                15400,
                0,
                0,
            ]);
            block(b"DATA", 15000, 8, &map);
            for (id, next, prev, label, value) in [
                (14100, 0, 0, "Vector", 0),
                (14200, 0, 0, "UV", 0),
                (15100, 15200, 0, "Vector", if math { 14500 } else { 0 }),
                (
                    15200,
                    15300,
                    15100,
                    if math { "Vector_001" } else { "Location" },
                    15600,
                ),
                (
                    15300,
                    15400,
                    15200,
                    if math { "Vector_002" } else { "Rotation" },
                    15700,
                ),
                (15400, 0, 15300, "Scale", if math { 14600 } else { 15800 }),
                (15500, 0, 0, "Vector", 0),
            ] {
                let mut socket = vec![next, prev];
                socket.extend(words(label));
                socket.push(value);
                block(b"DATA", id, 9, &socket);
            }
            let x = if matches!(mode, Tilted) { 0.1 } else { 0. };
            let z = match mode {
                InverseUniform | InverseReflection | InverseShear | ChainInverse | ChainShear => {
                    0.37
                }
                InverseAxes => 0.,
                _ => std::f32::consts::FRAC_PI_2,
            };
            let (offset, scale) = match mode {
                Overflow => (f32::MIN, f32::MAX),
                Invalid => (f32::NAN, 1.),
                InverseUniform => (2.25, -3.),
                InverseReflection => (2.25, 3.),
                InverseZero => (2.25, 0.),
                _ => (2.25, 2.),
            };
            for (id, values) in [
                (15600, [offset, 0.75, 0.]),
                (
                    15700,
                    if math {
                        [0.125, -0.375, 0.]
                    } else {
                        [x, 0., z]
                    },
                ),
                (
                    15800,
                    [if matches!(mode, ChainZero) { 0. } else { -3. }, scale, 1.],
                ),
            ] {
                block(b"DATA", id, 23, &values.map(f32::to_bits));
            }
            let input = if let VectorMath(_, slot) = mode {
                block(b"DATA", 14500, 23, &[-0.5, 1.25, 1.].map(f32::to_bits));
                block(b"DATA", 14600, 19, &[0.625f32.to_bits()]);
                15100 + 100 * (slot % 4)
            } else {
                15100
            };
            let next = if matches!(mode, Dynamic | VectorMath(_, 4)) {
                15900
            } else {
                0
            };
            block(b"DATA", 4500, 11, &[5900, 4400, 1600, 2800, 2, 0]);
            let (source, out) = if matches!(mode, Cycle) {
                (30000, 30500)
            } else {
                (14000, 14200)
            };
            block(b"DATA", 5900, 11, &[16000, 4500, source, input, 2, out]);
            if chained {
                let mut second = vec![0, 15000];
                second.extend(words("ShaderNodeMapping"));
                second.extend([
                    0,
                    u32::from(matches!(mode, ChainInverse)),
                    30100,
                    30400,
                    0,
                    0,
                ]);
                block(b"DATA", 30000, 8, &second);
                for (id, next, prev, label, value) in [
                    (30100, 30200, 0, "Vector", 0),
                    (30200, 30300, 30100, "Location", 30600),
                    (30300, 30400, 30200, "Rotation", 30700),
                    (30400, 0, 30300, "Scale", 30800),
                    (30500, 0, 0, "Vector", 0),
                ] {
                    let mut socket = vec![next, prev];
                    socket.extend(words(label));
                    socket.push(value);
                    block(b"DATA", id, 9, &socket);
                }
                let scale = if matches!(mode, ChainInverse | ChainShear) {
                    [-3., 2., 1.]
                } else {
                    [1.25, 1.25, 1.]
                };
                for (id, v) in [
                    (30600, [-0.5, 0.25, 0.]),
                    (30700, [0., 0., 0.37]),
                    (30800, scale),
                ] {
                    block(b"DATA", id, 23, &v.map(f32::to_bits));
                }
                block(b"DATA", 16000, 11, &[30900, 5900, 15000, 30100, 2, 15500]);
                block(b"DATA", 30900, 11, &[0, 16000, 30000, 14100, 2, 30500]);
            } else {
                block(b"DATA", 16000, 11, &[next, 5900, 15000, 14100, 2, 15500]);
            }
            if next != 0 {
                block(b"DATA", 15900, 11, &[0, 16000, 14000, 15200, 2, 14200]);
            }
        } else if let Feed::NormalMap(mode) = feed {
            let scalar = matches!(
                mode,
                Normal::BumpRed | Normal::BumpMultiplied | Normal::BumpNegative
            );
            let mut node = vec![if scalar || layered { 14000 } else { 0 }, 1600];
            let bump = bump_surface || matches!(mode, Normal::Bump | Normal::BumpZero);
            node.extend(words(if bump {
                "ShaderNodeBump"
            } else {
                "ShaderNodeNormalMap"
            }));
            let muted = if matches!(mode, Normal::Muted) {
                512
            } else {
                0
            };
            let last = if layered {
                13800
            } else if bump {
                13600
            } else {
                13200
            };
            node.extend([
                muted,
                u32::from(matches!(mode, Normal::BumpInverted)),
                13100,
                last,
                0,
                13400,
            ]);
            block(b"DATA", 13000, 8, &node);
            let mut data = vec![u32::from(matches!(mode, Normal::Object))];
            data.extend(words(
                if matches!(mode, Normal::AlternateUv | Normal::Named) {
                    "Detail"
                } else {
                    "UVMap"
                },
            ));
            block(b"DATA", 13400, 21, &data);
            for (id, next, prev, label, value) in [
                (3700, 0, 0, "Color", 0),
                (13100, 13200, 0, "Strength", 13500),
                (
                    13200,
                    if bump { 13600 } else { 0 },
                    13100,
                    if bump { "Height" } else { "Color" },
                    0,
                ),
                (13300, 0, 0, "Normal", 0),
            ] {
                let mut socket = vec![next, prev];
                socket.extend(words(label));
                socket.push(value);
                block(b"DATA", id, 9, &socket);
            }
            if bump {
                let mut socket = vec![if layered { 13800 } else { 0 }, 13200];
                socket.extend(words("Distance"));
                socket.push(13700);
                block(b"DATA", 13600, 9, &socket);
                block(b"DATA", 13700, 19, &[0.09f32.to_bits()]);
            }
            let amount = match mode {
                Normal::Zero | Normal::BumpZero | Normal::LayerZero => 0.,
                Normal::Boost => 2.,
                _ => 0.25_f32,
            };
            block(b"DATA", 13500, 19, &[amount.to_bits()]);
            let extra = if matches!(mode, Normal::Linked) || scalar || layered {
                5800
            } else {
                0
            };
            let height = if scalar { 14100 } else { 13200 };
            let output = if layered { 3800 } else { 3700 };
            block(b"DATA", 4500, 11, &[5700, 4400, 1600, height, 2, output]);
            block(b"DATA", 5700, 11, &[extra, 4500, 13000, 2800, 2, 13300]);
            if layered {
                let mut node = vec![0, 13000];
                node.extend(words("ShaderNodeNormalMap"));
                node.extend([0, 0, 14100, 14200, 0, 13400]);
                block(b"DATA", 14000, 8, &node);
                block(b"DATA", 14400, 19, &[0.5f32.to_bits()]);
                for (id, next, prev, label, value) in [
                    (3800, 0, 0, "Alpha", 0),
                    (13800, 0, 13600, "Normal", 0),
                    (14100, 14200, 0, "Strength", 14400),
                    (14200, 0, 14100, "Color", 0),
                    (14300, 0, 0, "Normal", 0),
                ] {
                    let mut socket = vec![next, prev];
                    socket.extend(words(label));
                    socket.push(value);
                    block(b"DATA", id, 9, &socket);
                }
                let source = if matches!(mode, Normal::LayerSmall) {
                    1500
                } else {
                    1600
                };
                block(b"DATA", 5800, 11, &[5900, 5700, source, 14200, 2, 3700]);
                block(b"DATA", 5900, 11, &[0, 5800, 14000, 13800, 2, 14300]);
            } else if scalar {
                let split = matches!(mode, Normal::BumpRed);
                let mut node = vec![0, 13000];
                node.extend(words(if split {
                    "ShaderNodeSeparateColor"
                } else {
                    "ShaderNodeMath"
                }));
                node.extend(if split {
                    [0, 0, 14100, 14100, 0, 14500]
                } else {
                    [0, 2, 14100, 14200, 0, 0]
                });
                block(b"DATA", 14000, 8, &node);
                block(b"DATA", 14500, 18, &[0]);
                let gain = if matches!(mode, Normal::BumpNegative) {
                    -2.0f32
                } else {
                    0.5
                };
                block(b"DATA", 14400, 19, &[gain.to_bits()]);
                for (id, next, prev, label, value) in [
                    (
                        14100,
                        if split { 0 } else { 14200 },
                        0,
                        if split { "Color" } else { "Value" },
                        0,
                    ),
                    (14200, 0, 14100, "Value_001", 14400),
                    (14300, 0, 0, if split { "Red" } else { "Value" }, 0),
                ] {
                    let mut socket = vec![next, prev];
                    socket.extend(words(label));
                    socket.push(value);
                    block(b"DATA", id, 9, &socket);
                }
                block(b"DATA", 5800, 11, &[0, 5700, 14000, 13200, 2, 14300]);
            } else if extra != 0 {
                block(b"DATA", 5800, 11, &[0, 5700, 1600, 13100, 2, 3700]);
            }
        } else {
            let next = if split || opacity { 4600 } else { 0 };
            let flags = if matches!(feed, Feed::Split(Channels::ClipCanonical)) {
                18
            } else {
                2
            };
            block(b"DATA", 4500, 11, &[next, 4400, 1600, 2800, flags, 0]);
        }
        if let Feed::Opacity(alpha) = feed {
            for (at, name, value) in [
                (
                    2900,
                    if matches!(alpha, Alpha::ClipRoughness | Alpha::ClipOpaqueRoughness) {
                        "Roughness"
                    } else {
                        "Alpha"
                    },
                    3900,
                ),
                (3700, "Color", 0),
                (3800, "Alpha", 0),
            ] {
                let mut s = vec![0, if at == 2900 { 2800 } else { 0 }];
                s.extend(words(name));
                s.push(value);
                block(b"DATA", at, 9, &s);
            }
            let default = if matches!(alpha, Alpha::LowDefault) {
                0.22_f32
            } else {
                1.
            };
            block(b"DATA", 3900, 19, &[default.to_bits()]);
            let from = if matches!(alpha, Alpha::OtherImage) {
                1600
            } else {
                1500
            };
            let flags = if matches!(alpha, Alpha::MutedLink) {
                18
            } else {
                2
            };
            let socket = if matches!(alpha, Alpha::WrongOutput) {
                3700
            } else {
                3800
            };
            let (dest, next) = if math.is_some() {
                (9000, math_link)
            } else {
                (alpha_socket, clip_link)
            };
            block(b"DATA", 4600, 11, &[next, 4500, from, dest, flags, socket]);
        }
        if let Feed::Split(channels) = feed {
            let legacy = matches!(channels, Channels::LegacyRgb);
            let muted = matches!(channels, Channels::Muted);
            let hsv = matches!(channels, Channels::Hsv);
            let (name, input, g, b) = if legacy {
                ("ShaderNodeSeparateRGB", "Image", "G", "B")
            } else {
                ("ShaderNodeSeparateColor", "Color", "Green", "Blue")
            };
            let mut node = vec![after_split, 1600];
            node.extend(words(name));
            node.extend([
                if muted { 512 } else { 0 },
                0,
                3400,
                3400,
                0,
                if legacy { 0 } else { 3900 },
            ]);
            block(b"DATA", 1700, 8, &node);
            block(b"DATA", 3900, 18, &[u32::from(hsv)]);
            for (at, next, prev, label) in [
                (3200, 3300, 2800, "Metallic"),
                (3300, 0, 3200, "Roughness"),
                (3400, 0, 0, input),
                (3500, 3600, 0, g),
                (3600, 0, 3500, b),
                (3700, 0, 0, "Color"),
                (3800, 0, 0, "Alpha"),
            ] {
                let mut socket = vec![next, prev];
                socket.extend(words(label));
                socket.push(match (channels, at) {
                    (Channels::DirectRough | Channels::DirectAlpha, 3200) => 47000,
                    (Channels::DirectMetal, 3300) => 48000,
                    _ => 0,
                });
                block(b"DATA", at, 9, &socket);
            }
            block(b"DATA", 47000, 19, &[0.32f32.to_bits()]);
            block(b"DATA", 48000, 19, &[0.47f32.to_bits()]);
            // One Non-Color Image Texture supplies the separate node.
            let (rough, metal) = if matches!(channels, Channels::Swapped) {
                (3600, 3500)
            } else {
                (3500, 3600)
            };
            block(b"DATA", 4600, 11, &[4700, 4500, 1600, 3400, 2, 3700]);
            let pair = matches!(
                channels,
                Channels::Pair | Channels::PairDims | Channels::PairSampler
            );
            let (metal_source, metal) = if pair || matches!(channels, Channels::DirectMetal) {
                (1600, 3700)
            } else {
                (1700, metal)
            };
            let flags = if matches!(
                channels,
                Channels::DirectRough | Channels::DirectAlpha | Channels::GreenOnly
            ) {
                18
            } else {
                2
            };
            block(
                b"DATA",
                4700,
                11,
                &[4800, 4600, metal_source, 3200, flags, metal],
            );
            let dest = match math {
                Some(Math::ReversedZero) => 9100,
                Some(_) => 9000,
                None => 3300,
            };
            let next = if ao.is_some() { 4900 } else { math_link };
            let (rough_source, rough) = match channels {
                Channels::DirectRough => (1600, 3700),
                Channels::DirectAlpha => (1600, 3800),
                _ if pair => (1500, 3700),
                _ => (1700, rough),
            };
            let flags = if matches!(channels, Channels::DirectMetal) {
                18
            } else {
                2
            };
            block(
                b"DATA",
                4800,
                11,
                &[next, 4700, rough_source, dest, flags, rough],
            );
        }
        if let Some(op) = math {
            let mut node = vec![mix_node.max(clip_node), if split { 1700 } else { 1600 }];
            node.extend(words("ShaderNodeMath"));
            node.extend([
                if matches!(op, Math::Muted) { 512 } else { 0 },
                if matches!(op, Math::Add) { 0 } else { 2 },
                9000,
                9100,
                0,
                0,
            ]);
            block(b"DATA", 1800, 8, &node);
            for (at, next, prev, label) in [
                (9000, 9100, 0, "Value"),
                (9100, 0, 9000, "Value_001"),
                (9200, 0, 0, "Value"),
            ] {
                let mut socket = vec![next, prev];
                socket.extend(words(label));
                socket.push(9300);
                block(b"DATA", at, 9, &socket);
            }
            let value = match op {
                Math::ReversedZero => 0.,
                Math::OutOfRange => 1.25,
                Math::NonFinite => f32::NAN,
                _ => 0.25,
            };
            block(b"DATA", 9300, 19, &[value.to_bits()]);
            let (prev, dest) = if split {
                (4800, 3300)
            } else {
                (4600, alpha_socket)
            };
            let next = match (tint, op) {
                (Some(_), _) => 5200,
                (_, Math::BothLinked) => 5100,
                _ => clip_link,
            };
            block(b"DATA", 4900, 11, &[next, prev, 1800, dest, 2, 9200]);
            if next == 5100 {
                block(b"DATA", 5100, 11, &[0, 4900, 1700, 9100, 2, 3600]);
            }
        }

        if let Some(kind) = cutout {
            // glTF alpha clip is 1 - (alpha < cutoff), optionally after a multiplier.
            use Cutout::*;
            let cutoff = match kind {
                Zero => 0.,
                Negative => -0.25,
                _ => 0.125_f32,
            };
            let compare = if matches!(kind, GreaterThan) { 16 } else { 15 };
            let one = if matches!(kind, Inverted) { 0.0 } else { 1.0 };
            let (prev_node, prev_link) = if math.is_some() {
                (1800, 4900)
            } else {
                (1600, 4600)
            };
            for (id, prev, next, operation, value) in [
                (11000, prev_node, 12000, compare, cutoff),
                (12000, 11000, 0, 1, one),
            ] {
                let mut node = vec![next, prev];
                node.extend(words("ShaderNodeMath"));
                let muted = if id == 11000 && matches!(kind, Muted) {
                    512
                } else {
                    0
                };
                node.extend([muted, operation, id + 100, id + 200, 0, 0]);
                block(b"DATA", id, 8, &node);
                for (at, next, prev, identifier) in [
                    (100, 200, 0, "Value"),
                    (200, 0, 100, "Value_001"),
                    (300, 0, 0, "Value"),
                ] {
                    let addr = |k: u32| if k == 0 { 0 } else { id + k };
                    let mut socket = vec![addr(next), addr(prev)];
                    socket.extend(words(identifier));
                    socket.push(id + 400);
                    block(b"DATA", id + at, 9, &socket);
                }
                block(b"DATA", id + 400, 19, &[value.to_bits()]);
            }
            let next = if matches!(kind, Dynamic) { 5600 } else { 0 };
            block(
                b"DATA",
                5400,
                11,
                &[5500, prev_link, 11000, 12200, 2, 11300],
            );
            block(b"DATA", 5500, 11, &[next, 5400, 12000, 2900, 2, 12300]);
            if next != 0 {
                block(b"DATA", 5600, 11, &[0, 5500, 1500, 11200, 2, 3800]);
            }
        }

        if let Some(mode) = ao {
            use Occlusion::*;
            // A glTF group holds metadata independently of the surface.
            let mut group = vec![mix_node, 1700];
            group.extend(words("ShaderNodeGroup"));
            let flag = if matches!(mode, Muted) { 512 } else { 0 };
            group.extend([flag, 0, 10100, 10100, 10200, 0]);
            block(b"DATA", 1800, 8, &group);
            let mut input = vec![0, 0];
            input.extend(words("Socket_0"));
            input.push(0);
            input.extend(words(if matches!(mode, WrongInput) {
                "Thickness"
            } else {
                "Occlusion"
            }));
            block(b"DATA", 10100, 9, &input);
            let mut tree = vec![0; 4];
            tree.extend(words(match mode {
                Legacy => "NTglTF Settings",
                WrongGroup => "NTStudio",
                _ => "NTglTF Material Output",
            }));
            block(b"DATA", 10200, 7, &tree);
            let mut red = vec![0, 0];
            red.extend(words("Red"));
            red.push(0);
            block(b"DATA", 10300, 9, &red);
            let (src, out) = match mode {
                Direct => (1600, 3700),
                Blue => (1700, 3600),
                _ => (1700, 10300),
            };
            let dest = if matches!(mode, Reversed) {
                9500
            } else if strength {
                9600
            } else {
                10100
            };
            let next = if strength { 5200 } else { 0 };
            block(b"DATA", 4900, 11, &[next, 4800, src, dest, 2, out]);
            if strength {
                block(b"DATA", 5200, 11, &[0, 4900, 1900, 10100, 2, 9700]);
            }
        }

        if mix_node != 0 {
            // Color and emission use Multiply, occlusion uses Mix with white.
            let mode = tint.unwrap_or(Tint::Color);
            let (kind, fac, a, b, out) = if matches!(mode, Tint::Legacy) {
                ("ShaderNodeMixRGB", "Fac", "Color1", "Color2", "Color")
            } else {
                (
                    "ShaderNodeMix",
                    "Factor_Float",
                    "A_Color",
                    "B_Color",
                    "Result_Color",
                )
            };
            let mut node = vec![0, 1800];
            node.extend(words(kind));
            node.extend([0, 2, 9400, 9600, 0, 10000]);
            block(b"DATA", 1900, 8, &node);
            let blend = if strength {
                0
            } else if matches!(mode, Tint::Add) {
                1
            } else {
                2
            };
            let clamp = u32::from(matches!(mode, Tint::Clamped));
            block(b"DATA", 10000, 20, &[2, blend, clamp]);
            for (at, next, prev, label, value) in [
                (9400, 9500, 0, fac, 9800),
                (9500, 9600, 9400, a, 9900),
                (9600, 0, 9500, b, 9900),
                (9700, 0, 0, out, 0),
            ] {
                let mut socket = vec![next, prev];
                socket.extend(words(label));
                socket.push(value);
                block(b"DATA", at, 9, &socket);
            }
            let factor = if matches!(ao, Some(Occlusion::Zero)) {
                0.
            } else if strength {
                0.25
            } else if matches!(mode, Tint::Half | Tint::ReversedHalf) {
                0.5_f32
            } else {
                1.0
            };
            block(b"DATA", 9800, 19, &[factor.to_bits()]);
            let color = match ao {
                Some(Occlusion::Black) => [0.0_f32, 0., 0., 1.],
                Some(_) => [1.; 4],
                None => [0.25, 0.75, 0.5, 1.],
            };
            block(b"DATA", 9900, 10, &color.map(f32::to_bits));
        }
        if let Some(mode) = tint {
            let to = if matches!(mode, Tint::Reversed | Tint::ReversedHalf) {
                9600
            } else {
                9500
            };
            let from = if matches!(mode, Tint::WrongChannel) {
                3800
            } else {
                3700
            };
            let next = if last_link == 5300 { 5300 } else { 0 };
            block(b"DATA", 5200, 11, &[next, 4900, 1500, to, 2, from]);
            if next != 0 {
                let to = if matches!(mode, Tint::LinkedFactor) {
                    9400
                } else {
                    9600
                };
                block(b"DATA", 5300, 11, &[0, 5200, 1500, to, 2, 3700]);
            }
        }

        let pixel = matches!(
            feed,
            Feed::Transfer(..)
                | Feed::Opacity(Alpha::Paired | Alpha::ClipPaired | Alpha::ClipRoughness)
        )
        .then(midtones);
        let data = if bump_surface {
            let mut bytes = Vec::new();
            let mut png = png::Encoder::new(&mut bytes, 5, 1);
            let ramp = [0, 64, 128, 192, 255];
            let pixels = if layered {
                png.set_color(png::ColorType::Rgba);
                ramp.into_iter().flat_map(|a| [128, 192, 238, a]).collect()
            } else if matches!(feed, Feed::NormalMap(Normal::BumpRed)) {
                png.set_color(png::ColorType::Rgb);
                ramp.into_iter().flat_map(|r| [r, 255 - r, 0]).collect()
            } else {
                png.set_color(png::ColorType::Grayscale);
                ramp.to_vec()
            };
            png.write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
            Some(bytes)
        } else {
            matches!(
                feed,
                Feed::Split(
                    Channels::SrgbImage
                        | Channels::ClipCanonical
                        | Channels::DirectMetal
                        | Channels::DirectRough
                        | Channels::DirectAlpha
                        | Channels::PairDims
                )
            )
            .then(midtones)
        };
        for (id, contents) in [
            (6000, pixel.as_deref().unwrap_or(RED)),
            (6100, data.as_deref().unwrap_or(BLUE)),
        ] {
            let mut image = words("IMMap").to_vec();
            image.push(id + 1000);
            let color = if let Feed::Transfer(space, _) = feed {
                space
            } else if (opacity && !matches!(tint, Some(Tint::NonColor)))
                || matches!(
                    feed,
                    Feed::Split(Channels::SrgbImage) | Feed::NormalMap(Normal::Srgb)
                )
            {
                "sRGB"
            } else {
                "Non-Color"
            };
            image.extend(words(color));
            image.push(match feed {
                Feed::Transfer(_, mode) => mode,
                Feed::Opacity(Alpha::Premultiplied) => 1,
                Feed::Opacity(Alpha::ChannelPacked) => 2,
                _ if layered => 2,
                Feed::Opacity(Alpha::Ignored | Alpha::ScaledIgnored) => 3,
                _ => 0,
            });
            block(b"IM\0\0", id, 14, &image);
            let size = match feed {
                Feed::Packed(Some(n)) if id == 6000 => n as u32,
                _ => contents.len() as u32,
            };
            block(b"DATA", id + 1000, 15, &[size, id + 2000]);
            let mut padded = contents.to_vec();
            padded.resize(padded.len().next_multiple_of(4), 0xcb);
            let data = padded
                .chunks_exact(4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                .collect::<Vec<_>>();
            block(b"DATA", id + 2000, 3, &data);
        }
    }
    block(b"DNA1", 5000, 3, &dna());
    block(b"ENDB", 0, 3, &[]);
    let path =
        std::env::temp_dir().join(format!("reze_surface_{}_{case}.blend", std::process::id()));
    std::fs::write(&path, file).unwrap();
    let model = load(&path, Default::default()).unwrap();
    std::fs::remove_file(path).unwrap();
    model
}

#[test]
fn follows_the_active_output_surface_through_reroutes() {
    for active in [0, 1] {
        let m = material(
            &format!("active_{active}"),
            "CYCLES",
            [0, 0],
            active,
            Feed::Second,
        );
        assert_eq!(m.materials[0].base_color, [FIRST, SECOND][active]);
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
    }
}

#[test]
fn the_engine_specific_output_takes_precedence_over_all() {
    for (engine, targets, expected) in [
        ("CYCLES", [0, 2], SECOND),
        ("CYCLES", [0, 1], FIRST),
        ("BLENDER_EEVEE_NEXT", [0, 1], SECOND),
        ("BLENDER_EEVEE", [0, 2], FIRST),
    ] {
        let m = material(
            &format!("{engine}_{}", targets[1]),
            engine,
            targets,
            0,
            Feed::Second,
        );
        assert_eq!(m.materials[0].base_color, expected);
    }
}

#[test]
fn missing_and_inactive_surfaces_do_not_use_unrelated_nodes() {
    for (name, feed) in [
        ("disconnected", Feed::Disconnected),
        ("cycle", Feed::Cycle),
        ("muted", Feed::Muted),
    ] {
        let m = material(name, "CYCLES", [0, 0], 1, feed);
        assert_eq!(m.materials[0].base_color, VIEWPORT);
        assert!(m.warnings.iter().any(|w| w.contains("viewport")));
    }
}

// One-pixel images whose payloads end before their padded DATA blocks.
const RED: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 248, 207, 192, 0, 0, 3, 1,
    1, 0, 201, 254, 146, 239, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];
const BLUE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0,
    0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 248, 15, 0, 1, 3,
    1, 0, 8, 137, 194, 236, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

#[test]
fn packed_images_keep_byte_length_and_share_by_id_instead_of_display_name() {
    let m = material("packed", "CYCLES", [0, 0], 1, Feed::Packed(None));
    assert_eq!(m.images.len(), 2);
    let mat = &m.materials[0];
    assert_eq!(mat.base_texture, mat.emissive_texture);
    assert_ne!(mat.base_texture, mat.normal_texture);
    let base = &m.images[mat.base_texture.unwrap()];
    let normal = &m.images[mat.normal_texture.unwrap()];
    assert_eq!(base.name, normal.name);
    assert_eq!(base.data, RED);
    assert_eq!(normal.data, BLUE);
}

#[test]
fn malformed_packed_size_does_not_copy_the_wrong_bytes() {
    for n in [-1, 0, i32::MAX] {
        let m = material(
            &format!("bad_size_{n}"),
            "CYCLES",
            [0, 0],
            1,
            Feed::Packed(Some(n)),
        );
        let mat = &m.materials[0];
        assert!(mat.base_texture.is_none() && mat.emissive_texture.is_none());
        assert_eq!(m.images[mat.normal_texture.unwrap()].data, BLUE);
        assert!(m.warnings.iter().any(|w| w.contains("invalid byte count")));
    }
}

#[test]
fn separate_color_and_separate_rgb_preserve_packed_channels() {
    use Channels::*;
    for channels in [Rgb, LegacyRgb, Hsv, Muted, SrgbImage, PairDims, PairSampler] {
        let case = format!("channels_{channels:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::Split(channels));
        let p = &m.materials[0];
        if matches!(channels, Rgb | LegacyRgb | SrgbImage) {
            let i = p.metal_rough_texture.expect("packed metal and roughness");
            if matches!(channels, SrgbImage) {
                assert_eq!(p.normal_texture, Some(i));
                check_pixels(&m.images[i].data, [55, 13, 4, 77, 0, 255, 55, 191]);
                assert_eq!(m.images.len(), 2);
            } else {
                assert_eq!(m.images[i].data, BLUE);
            }
            assert_eq!((p.metallic, p.roughness), (1., 1.));
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert_eq!(p.metal_rough_texture, None, "{case}");
            for channel in ["Roughness", "Metallic"] {
                assert!(m.warnings.iter().any(|w| w.contains(channel)), "{case}");
            }
        }
    }
}

#[test]
fn image_alpha_follows_the_base_color_lookup() {
    use Alpha::*;
    for alpha in [
        Paired,
        LowDefault,
        ChannelPacked,
        Premultiplied,
        OtherImage,
        WrongOutput,
        MutedLink,
        Ignored,
    ] {
        let case = format!("alpha_{alpha:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::Opacity(alpha));
        let p = &m.materials[0];
        if matches!(alpha, Paired) {
            assert_eq!(m.images[p.base_texture.unwrap()].data, midtones());
        } else {
            assert_eq!(m.images[p.base_texture.unwrap()].data, RED);
        }
        assert_eq!(p.base_color[3], 1., "{case}");
        let expected = if matches!(alpha, Paired | LowDefault | ChannelPacked) {
            "BLEND"
        } else {
            "OPAQUE"
        };
        assert_eq!(p.alpha, expected, "{case}");
        let warns = m.warnings.iter().any(|w| w.contains("Alpha"));
        assert_eq!(
            warns,
            matches!(alpha, OtherImage | WrongOutput | Premultiplied),
            "{case}"
        );
    }
}

#[test]
fn one_constant_multiply_preserves_packed_factors() {
    use Math::*;
    for op in [
        Quarter,
        ReversedZero,
        Add,
        OutOfRange,
        NonFinite,
        Muted,
        BothLinked,
    ] {
        let case = format!("scaled_{op:?}");
        let m = material(
            &case,
            "CYCLES",
            [0, 0],
            1,
            Feed::Split(Channels::Scaled(op)),
        );
        let p = &m.materials[0];
        if matches!(op, Quarter | ReversedZero) {
            assert_eq!(
                m.images[p.metal_rough_texture.expect("packed map")].data,
                BLUE
            );
            assert_eq!(p.metallic, 1.);
            assert_eq!(p.roughness, if matches!(op, Quarter) { 0.25 } else { 0. });
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert_eq!(p.metal_rough_texture, None, "{case}");
            assert!(m.warnings.iter().any(|w| w.contains("Roughness")), "{case}");
        }
    }
}

#[test]
fn scaled_alpha_needs_a_real_alpha_channel_lookup() {
    for alpha in [Alpha::Scaled, Alpha::ScaledIgnored] {
        let case = format!("scaled_{alpha:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::Opacity(alpha));
        let p = &m.materials[0];
        if matches!(alpha, Alpha::Scaled) {
            assert_eq!(p.alpha, "BLEND");
            assert_eq!(p.base_color, [1., 1., 1., 0.25]);
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert_eq!(p.alpha, "OPAQUE");
            assert!(m.warnings.iter().any(|w| w.contains("Alpha")));
        }
    }
}

#[test]
fn color_mix_factors_survive_with_emission_and_independent_opacity() {
    use Tint::*;
    for mode in [
        Color,
        Legacy,
        Reversed,
        Half,
        ReversedHalf,
        Add,
        Clamped,
        BothLinked,
        LinkedFactor,
        WrongChannel,
        NonColor,
    ] {
        let case = format!("tint_{mode:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::Opacity(Alpha::Tint(mode)));
        let p = &m.materials[0];
        if matches!(mode, Color | Legacy | Reversed | Half | NonColor) {
            let rgb = if matches!(mode, Half) {
                [0.625, 0.875, 0.75]
            } else {
                [0.25, 0.75, 0.5]
            };
            assert_eq!(p.base_color, [rgb[0], rgb[1], rgb[2], 0.25], "{case}");
            assert_eq!(p.alpha, "BLEND");
            assert_eq!(p.emissive, rgb);
            assert_eq!(p.emissive_texture, p.base_texture);
            assert_eq!(m.images[p.base_texture.unwrap()].data, RED);
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert_eq!(p.base_texture, None, "{case}");
            assert_eq!(p.emissive_texture, None, "{case}");
            assert!(m.warnings.iter().any(|w| w.contains("not baked")), "{case}");
        }
    }
}

/// Exercise the public writer as well as its own glTF reader.
fn roundtrip_document(m: &Model, case: &str) -> (serde_json::Value, reze_io::Material) {
    let path =
        std::env::temp_dir().join(format!("reze_material_{}_{case}.glb", std::process::id()));
    reze_io::write_glb(m, &path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut back = load(&path, Default::default()).unwrap();
    std::fs::remove_file(path).unwrap();
    let n = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let root: serde_json::Value = serde_json::from_slice(&bytes[20..20 + n]).unwrap();
    assert_eq!(
        root["extensionsUsed"]
            .as_array()
            .is_some_and(|v| v.iter().any(|x| x == "KHR_texture_transform")),
        m.materials[0]
            .texture_settings
            .iter()
            .any(|s| s.transform.is_some()),
        "{case}",
    );
    for ext in ["KHR_materials_clearcoat", "KHR_materials_emissive_strength"] {
        assert_eq!(
            root["extensionsUsed"]
                .as_array()
                .is_some_and(|used| used.iter().any(|v| v == ext)),
            root["materials"][0]["extensions"][ext].is_object(),
            "{case}: {ext}",
        );
    }
    (root, back.materials.remove(0))
}

fn roundtrip(m: &Model, case: &str) -> (serde_json::Value, reze_io::Material) {
    let (mut root, back) = roundtrip_document(m, case);
    (root["materials"][0].take(), back)
}

#[test]
fn occlusion_uses_the_gltf_group_red_channel_and_explicit_strength() {
    use Occlusion::*;
    for mode in [
        Packed, Direct, Legacy, Scaled, Reversed, Zero, Black, WrongGroup, WrongInput, Muted, Blue,
    ] {
        let case = format!("occlusion_{mode:?}");
        let m = material(
            &case,
            "CYCLES",
            [0, 0],
            1,
            Feed::Split(Channels::Ambient(mode)),
        );
        let p = &m.materials[0];
        let packed = p.metal_rough_texture.expect("independent packed map");
        let strength = match mode {
            Packed | Direct | Legacy => 1.,
            Scaled => 0.25,
            Reversed => 0.75,
            Zero => 0.,
            _ => {
                assert_eq!(p.occlusion_texture, None, "{case}");
                assert_eq!(
                    m.warnings.iter().any(|w| w.contains("Occlusion")),
                    matches!(mode, Black | Blue),
                    "{case}"
                );
                continue;
            }
        };
        assert_eq!(p.occlusion_texture, Some(packed), "{case}");
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        let (written, back) = roundtrip(&m, &case);
        assert_eq!(back.occlusion_strength as f64, strength, "{case}");
        let slot = &written["occlusionTexture"];
        assert_eq!(slot["index"], packed);
        assert_eq!(slot["strength"].as_f64().unwrap_or(1.), strength, "{case}");
    }
}

#[test]
fn blender_cutouts_keep_the_threshold_and_any_preceding_factor() {
    use Cutout::*;
    for kind in [
        Plain,
        Scaled,
        Zero,
        Muted,
        Inverted,
        GreaterThan,
        Negative,
        Dynamic,
    ] {
        let case = format!("clip_{kind:?}");
        let m = material(
            &case,
            "CYCLES",
            [0, 0],
            1,
            Feed::Opacity(Alpha::Cutout(kind)),
        );
        let p = &m.materials[0];
        if !matches!(kind, Plain | Scaled | Zero) {
            assert_eq!(p.alpha, "OPAQUE", "{case}");
            assert!(m.warnings.iter().any(|w| w.contains("Alpha")), "{case}");
            continue;
        }
        assert_eq!(p.alpha, "MASK", "{case}");
        assert_eq!(
            p.base_color[3],
            if matches!(kind, Scaled) { 0.25 } else { 1.0 }
        );
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        let (written, back) = roundtrip(&m, &case);
        assert_eq!(back.alpha, "MASK");
        assert_eq!(back.alpha_cutoff, p.alpha_cutoff);
        assert_eq!(written["alphaMode"], "MASK");
        assert_eq!(
            written["alphaCutoff"],
            if matches!(kind, Zero) { 0. } else { 0.125 }
        );
    }
}

#[test]
fn tangent_maps_keep_fixed_strength_and_warn_about_unsupported_settings() {
    use Normal::*;
    for mode in [Low, Zero, Boost, Muted, Object, AlternateUv, Linked, Srgb] {
        let case = format!("normal_{mode:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::NormalMap(mode));
        let index = m.materials[0].normal_texture.expect("normal map");
        assert_eq!(m.images[index].data, BLUE);
        let expected = match mode {
            Low | Srgb => 0.25,
            Zero => 0.,
            Boost => 2.,
            _ => 1.,
        };
        let (written, back) = roundtrip(&m, &case);
        assert_eq!(back.normal_scale as f64, expected, "{case}");
        let slot = &written["normalTexture"];
        assert_eq!(slot["index"], index);
        assert_eq!(slot["scale"].as_f64().unwrap_or(1.), expected, "{case}");
        assert_eq!(
            m.warnings.iter().any(|w| w.contains("Normal Map")),
            expected == 1.,
            "{case}"
        );
    }
}

#[test]
fn mapping_keeps_the_image_on_flipped_uvs_and_rejects_other_spaces() {
    use Mapping::*;
    for kind in [
        Point,
        ChainShear,
        Cycle,
        VectorMath(3, 1),  // Division by UV is nonlinear.
        VectorMath(2, 4),  // Both multiply inputs are linked.
        VectorMath(21, 0), // Sine
        Tilted,
        Muted,
        Dynamic,
        AlternateUv,
        InverseShear,
        InverseZero,
        Normalized,
        Overflow,
        Invalid,
    ] {
        let case = format!("mapped_{kind:?}");
        let m = material(&case, "CYCLES", [0, 0], 1, Feed::Mapped(kind));
        let (written, back) = roundtrip(&m, &case);
        assert_eq!(back.texture_settings, m.materials[0].texture_settings);
        let color = &written["pbrMetallicRoughness"]["baseColorTexture"];
        let glow = &written["emissiveTexture"];
        assert_eq!(color["index"], glow["index"]);
        let ext = &color["extensions"]["KHR_texture_transform"];
        assert_eq!(ext, &glow["extensions"]["KHR_texture_transform"]);
        assert!(written["normalTexture"].get("extensions").is_none());
        if matches!(kind, Point) {
            assert_eq!(ext["scale"], serde_json::json!([-3., 2.]));
            for axis in [0, 1] {
                assert!((ext["offset"][axis].as_f64().unwrap() - 0.25).abs() < 1e-6);
            }
            assert!((ext["rotation"].as_f64().unwrap() - std::f64::consts::FRAC_PI_2).abs() < 1e-6);
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert!(ext.is_null(), "{case}");
            assert!(m.warnings.iter().any(|w| w.contains("mapping")), "{case}");
        }
    }
}

#[test]
fn chained_mapping_keeps_texture_positions_after_export() {
    use Mapping::*;
    for mode in [Chain, ChainZero, ChainInverse] {
        let case = format!("mapping_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Mapped(mode));
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let (written, back) = roundtrip(&model, &case);
        assert_eq!(back.texture_settings, model.materials[0].texture_settings);
        let ext = &written["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]
            ["KHR_texture_transform"];
        assert_eq!(
            ext,
            &written["emissiveTexture"]["extensions"]["KHR_texture_transform"]
        );
        let offset = [0, 1].map(|i| ext["offset"][i].as_f64().unwrap_or(0.));
        let scale = [0, 1].map(|i| ext["scale"][i].as_f64().unwrap_or(1.));
        let (s, c) = ext["rotation"].as_f64().unwrap_or(0.).sin_cos();
        let (sin, cos) = 0.37_f64.sin_cos();
        for (u, v) in [(0., 0.), (1., 1.), (-0.75, 1.25), (0.8, 0.2)] {
            let expected = if matches!(mode, Chain | ChainZero) {
                // A quarter turn and signed scale, then a rotated uniform scale.
                let sx = if matches!(mode, ChainZero) { 0. } else { -3. };
                let (x, y) = (2.25 - 2. * v, 0.75 + sx * u);
                [
                    -0.5 + 1.25 * (x * cos - y * sin),
                    0.25 + 1.25 * (x * sin + y * cos),
                ]
            } else {
                // The inverse alone would shear. Here the two linear parts cancel.
                [
                    u + (2.75 * cos + 0.5 * sin) / -3.,
                    v + (-2.75 * sin + 0.5 * cos) / 2.,
                ]
            };
            let actual = [
                offset[0] + c * scale[0] * u + s * scale[1] * (1. - v),
                1. - offset[1] + s * scale[0] * u - c * scale[1] * (1. - v),
            ];
            for i in 0..2 {
                assert!(
                    (expected[i] - actual[i]).abs() < 2e-6,
                    "{case}: {actual:?} vs {expected:?}"
                );
            }
        }
    }
}

#[test]
fn fixed_vector_math_maps_keep_operand_order_and_signed_scale() {
    for (op, slot) in [
        (0, 0),
        (0, 1),
        (1, 0),
        (1, 1),
        (2, 0),
        (2, 1),
        (3, 0),
        (10, 0),
        (26, 0),
        (26, 1),
        (26, 2),
    ] {
        let case = format!("uv_math_{op}_{slot}");
        let model = material(
            &case,
            "CYCLES",
            [0, 0],
            1,
            Feed::Mapped(Mapping::VectorMath(op, slot)),
        );
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let (doc, back) = roundtrip(&model, &case);
        assert_eq!(back.texture_settings, model.materials[0].texture_settings);
        let ext =
            &doc["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]["KHR_texture_transform"];
        assert_eq!(
            ext,
            &doc["emissiveTexture"]["extensions"]["KHR_texture_transform"]
        );
        let offset = [0, 1].map(|i| ext["offset"][i].as_f64().unwrap_or(0.));
        let scale = [0, 1].map(|i| ext["scale"][i].as_f64().unwrap_or(1.));
        for uv in [[0., 0.], [1., 1.], [-0.75, 1.25]] {
            let actual = [
                offset[0] + scale[0] * uv[0],
                1. - offset[1] - scale[1] * (1. - uv[1]),
            ];
            let mut args = [[-0.5, 1.25], [2.25, 0.75], [0.125, -0.375]];
            args[slot as usize] = uv;
            for i in 0..2 {
                let [a, b, c] = args.map(|v| v[i]);
                let want = match op {
                    0 => a + b,
                    1 => a - b,
                    2 => a * b,
                    3 => a / b,
                    10 => a * 0.625,
                    26 => a * b + c,
                    _ => unreachable!(),
                };
                assert!(
                    (actual[i] - want).abs() < 1e-6,
                    "{case}: {actual:?} vs {want}"
                );
            }
        }
    }
}

#[test]
fn image_lookups_share_bytes_but_keep_distinct_wrap_and_filter() {
    for (extension, interpolation, wrap, nearest, warn) in [
        (0, 1, 10497, true, false),
        (1, 0, 33071, false, false),
        (3, 1, 33648, true, false),
        (9, 1, 10497, true, true),  // Unknown extension
        (1, 2, 33071, false, true), // Cubic
    ] {
        let case = format!("sample_{extension}_{interpolation}");
        let model = material(
            &case,
            "CYCLES",
            [0, 0],
            1,
            Feed::Sampled(extension, interpolation),
        );
        let (root, back) = roundtrip_document(&model, &case);
        use reze_types::ImportedTextureRole::{BaseColor, Emissive, Normal};
        for role in [BaseColor, Emissive, Normal] {
            assert_eq!(back.sampling(role), model.materials[0].sampling(role));
        }
        let m = &root["materials"][0];
        let base = &m["pbrMetallicRoughness"]["baseColorTexture"];
        let normal = &m["normalTexture"];
        assert_eq!(m["emissiveTexture"]["index"], base["index"]);
        assert_ne!(base["index"], normal["index"], "{case}");
        assert_eq!(root["images"].as_array().unwrap().len(), 1);
        assert_eq!(root["textures"].as_array().unwrap().len(), 2);
        for (info, wrap, point) in [(base, wrap, nearest), (normal, 33648, false)] {
            let t = &root["textures"][info["index"].as_u64().unwrap() as usize];
            assert_eq!(t["source"], 0);
            let sampler = &root["samplers"][t["sampler"].as_u64().unwrap() as usize];
            assert_eq!(sampler["wrapS"], wrap);
            assert_eq!(sampler["wrapT"], wrap);
            assert_eq!(sampler["magFilter"], if point { 9728 } else { 9729 });
            assert_eq!(sampler["minFilter"], if point { 9984 } else { 9987 });
        }
        assert_eq!(
            !model.warnings.is_empty(),
            warn,
            "{case}: {:?}",
            model.warnings
        );
    }
}

#[test]
fn clipped_color_and_emission_share_a_border_without_altering_other_lookups() {
    use reze_types::ImportedTextureRole::{BaseColor, Emissive, Normal};
    for method in [0, 1] {
        let case = format!("clipped_{method}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Sampled(2, method));
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
        assert_eq!(model.images.len(), 2);
        let mat = &model.materials[0];
        assert_eq!(mat.base_texture, mat.emissive_texture);
        assert_eq!(model.images[mat.normal_texture.unwrap()].data, RED);
        let bytes = &model.images[mat.base_texture.unwrap()].data;
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let mut pixels = [0; 36];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (3, 3));
        assert_eq!(info.color_type, png::ColorType::Rgba);
        let mut expected = [0; 36];
        expected[16..20].copy_from_slice(&[255, 0, 0, 255]);
        assert_eq!(pixels, expected);
        let (root, back) = roundtrip_document(&model, &case);
        for role in [BaseColor, Emissive, Normal] {
            assert_eq!(back.sampling(role), mat.sampling(role));
        }
        let m = &root["materials"][0];
        let base = &m["pbrMetallicRoughness"]["baseColorTexture"];
        assert_eq!(base, &m["emissiveTexture"]);
        let t = &base["extensions"]["KHR_texture_transform"];
        for key in ["offset", "scale"] {
            for axis in 0..2 {
                assert!((t[key][axis].as_f64().unwrap() - 1.0 / 3.0).abs() < 1e-6);
            }
        }
        let texture = &root["textures"][base["index"].as_u64().unwrap() as usize];
        let sampler = &root["samplers"][texture["sampler"].as_u64().unwrap() as usize];
        assert_eq!(sampler["wrapS"], 33071);
        assert_eq!(sampler["wrapT"], 33071);
        assert_eq!(sampler["magFilter"], if method == 1 { 9728 } else { 9729 });
    }
}

#[test]
fn fixed_clearcoats_keep_roughness_and_share_the_material_with_hdr_glow() {
    use Coat::*;
    for mode in [
        Modern,
        Legacy,
        Gloss,
        Glow,
        Off,
        Tinted,
        CustomIor,
        LinkedWeight,
        LinkedRough,
        LinkedNormal,
        Invalid,
    ] {
        let case = format!("coat_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Coated(mode));
        let (written, back) = roundtrip(&model, &case);
        let coat = &written["extensions"]["KHR_materials_clearcoat"];
        let expected = match mode {
            Modern | Legacy | Glow => Some((0.75, 0.25)),
            Gloss => Some((1., 0.)),
            _ => None,
        };
        assert_eq!(
            back.clearcoat,
            expected.map(|(factor, roughness)| reze_types::ClearcoatDef { factor, roughness })
        );
        if let Some((weight, rough)) = expected {
            assert_eq!(coat["clearcoatFactor"], weight, "{case}");
            assert_eq!(coat["clearcoatRoughnessFactor"], rough, "{case}");
        } else {
            assert!(coat.is_null(), "{case}");
        }
        let warned = expected.is_none() && !matches!(mode, Off);
        assert_eq!(
            !model.warnings.is_empty(),
            warned,
            "{case}: {:?}",
            model.warnings
        );
        assert_eq!(
            back.emissive,
            if matches!(mode, Glow) {
                [4., 2., 0.]
            } else {
                [0.; 3]
            }
        );
    }
}

#[test]
fn shared_material_resolves_named_and_render_uv_sets_per_mesh() {
    for mode in [Mapping::Named, Mapping::Rendered] {
        let case = format!("uv_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Mapped(mode));
        let (root, back) = roundtrip_document(&model, &case);
        use reze_types::ImportedTextureRole::{BaseColor, Emissive, Normal};
        for role in [BaseColor, Emissive, Normal] {
            assert_eq!(back.sampling(role), model.materials[0].sampling(role));
        }
        let mut colors = Vec::new();
        for m in root["materials"].as_array().unwrap() {
            let base = &m["pbrMetallicRoughness"]["baseColorTexture"];
            assert!(
                base["extensions"]["KHR_texture_transform"]["rotation"].is_number(),
                "{case}: {base}"
            );
            assert_eq!(m["emissiveTexture"]["texCoord"], base["texCoord"]);
            colors.push(base["texCoord"].as_u64().unwrap_or(0));
            // No vector connected to the normal texture, so use the render layer.
            assert_eq!(
                m["normalTexture"]["texCoord"].as_u64().unwrap_or(0),
                u64::from(matches!(mode, Mapping::Rendered))
            );
        }
        colors.sort_unstable();
        colors.dedup();
        if matches!(mode, Mapping::Named) {
            assert_eq!(colors, [0, 1]);
        } else {
            assert_eq!(colors, [1]);
        }
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        assert_eq!(root["images"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn normal_map_and_image_must_use_the_same_uv_layer() {
    let case = "named_normal";
    let model = material(case, "CYCLES", [0, 0], 1, Feed::NormalMap(Normal::Named));
    let (root, _) = roundtrip_document(&model, case);
    let mats = root["materials"].as_array().unwrap();
    assert_eq!(mats.len(), 2);
    for m in mats {
        assert_eq!(m["normalTexture"]["texCoord"], 1);
    }
    // Only the first mesh renders its Detail layer. In the second mesh the
    // image samples Paint, which doesn't match the tangent frame of Detail.
    assert_eq!(mats[0]["normalTexture"]["scale"], 0.25);
    assert!(mats[1]["normalTexture"].get("scale").is_none());
    assert!(model.warnings.iter().any(|w| w.contains("Normal Map")));
}

fn midtones() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[128, 64, 32, 77, 0, 255, 128, 191])
        .unwrap();
    bytes
}

#[test]
fn mixed_color_and_data_roles_keep_linear_alpha_and_native_pixels() {
    for space in ["Non-Color", "Raw", "Linear Rec.709", "sRGB"] {
        let model = material(space, "CYCLES", [0, 0], 1, Feed::Transfer(space, 2));
        let m = &model.materials[0];
        assert!(model.warnings.is_empty(), "{space}: {:?}", model.warnings);
        assert_eq!(m.base_texture, m.emissive_texture);
        assert_ne!(m.base_texture, m.normal_texture, "{space}");
        assert_eq!(model.images.len(), 2);
        let base = &model.images[m.base_texture.unwrap()].data;
        let normal = &model.images[m.normal_texture.unwrap()].data;
        let (unchanged, changed, expected) = if space == "sRGB" {
            (base, normal, [55, 13, 4, 77, 0, 255, 55, 191])
        } else {
            (normal, base, [188, 137, 99, 77, 0, 255, 188, 191])
        };
        assert_eq!(unchanged, &midtones());
        check_pixels(changed, expected);
        let (doc, _) = roundtrip_document(&model, space);
        assert_eq!(doc["images"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn clipped_metal_and_roughness_keep_edge_channels_distinct_from_fixed_companions() {
    for (name, feed, inside, border, filter) in [
        (
            "alpha",
            Feed::Opacity(Alpha::ClipRoughness),
            vec![[255, 77, 255], [255, 191, 255]],
            [255, 0, 255],
            9729,
        ),
        (
            "coverage",
            Feed::Opacity(Alpha::ClipOpaqueRoughness),
            vec![[255, 255, 255]],
            [255, 0, 255],
            9729,
        ),
        (
            "pair",
            Feed::Split(Channels::ClipCanonical),
            vec![[255, 64, 32], [255, 255, 128]],
            [255, 0, 0],
            9728,
        ),
    ] {
        let case = format!("clip_scalar_{name}");
        let model = material(&case, "CYCLES", [0, 0], 1, feed);
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let m = &model.materials[0];
        let bytes = &model.images[m.metal_rough_texture.unwrap()].data;
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .unwrap();
        let width = inside.len() + 2;
        let mut pixels = vec![0; 9 * width];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (width as u32, 3));
        for (i, p) in pixels.chunks_exact(3).enumerate() {
            let edge = i < width || i >= 2 * width || i % width == 0 || i % width == width - 1;
            assert_eq!(
                p,
                if edge {
                    &border
                } else {
                    &inside[i % width - 1]
                },
                "{case} pixel {i}"
            );
        }
        let (root, back) = roundtrip_document(&model, &case);
        let role = reze_types::ImportedTextureRole::MetallicRoughness;
        assert_eq!(m.sampling(role), back.sampling(role));
        let slot = &root["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"];
        let transform = &slot["extensions"]["KHR_texture_transform"];
        assert!((transform["offset"][0].as_f64().unwrap() - 1. / width as f64).abs() < 1e-6);
        let texture = &root["textures"][slot["index"].as_u64().unwrap() as usize];
        let sampler = &root["samplers"][texture["sampler"].as_u64().unwrap() as usize];
        assert_eq!(sampler["wrapS"], 33071);
        assert_eq!(sampler["wrapT"], 33071);
        assert_eq!(sampler["magFilter"], filter);
    }
}

#[test]
fn only_a_clipped_opacity_lookup_extends_rgb_into_the_zero_alpha_border() {
    for (kind, alpha, left, right) in [
        (
            Alpha::ClipPaired,
            "BLEND",
            [128, 64, 32, 0],
            [0, 255, 128, 0],
        ),
        (Alpha::ClipRoughness, "OPAQUE", [0; 4], [0; 4]),
    ] {
        let model = material(
            &format!("border_{kind:?}"),
            "CYCLES",
            [0, 0],
            1,
            Feed::Opacity(kind),
        );
        let m = &model.materials[0];
        assert_eq!(m.alpha, alpha);
        let data = &model.images[m.base_texture.unwrap()].data;
        let mut reader = png::Decoder::new(std::io::Cursor::new(data))
            .read_info()
            .unwrap();
        let mut pixels = [0; 48];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!((info.width, info.height), (4, 3));
        assert_eq!(&pixels[16..20], &left);
        assert_eq!(&pixels[20..28], &[128, 64, 32, 77, 0, 255, 128, 191]);
        assert_eq!(&pixels[28..32], &right);
    }
}

#[test]
fn unlinked_straight_alpha_affects_blender_colors_but_not_data_maps() {
    for (space, mode, expected) in [
        ("sRGB", 0, [39, 19, 10, 77, 0, 191, 96, 191]),
        ("Linear Rec.709", 0, [109, 78, 55, 77, 0, 224, 165, 191]),
        ("Non-Color", 0, [188, 137, 99, 77, 0, 255, 188, 191]),
        ("Raw", 0, [188, 137, 99, 77, 0, 255, 188, 191]),
        ("sRGB", 2, [128, 64, 32, 77, 0, 255, 128, 191]),
        ("sRGB", 3, [128, 64, 32, 77, 0, 255, 128, 191]),
    ] {
        let case = format!("straight_{space}_{mode}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Transfer(space, mode));
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let m = &model.materials[0];
        assert_eq!(m.alpha, "OPAQUE");
        assert_eq!(m.base_texture, m.emissive_texture);
        assert_ne!(m.normal_texture, m.base_texture);
        assert_eq!(model.images.len(), 2);
        check_pixels(&model.images[m.base_texture.unwrap()].data, expected);
        let data = &model.images[m.normal_texture.unwrap()].data;
        if space == "sRGB" {
            check_pixels(data, [55, 13, 4, 77, 0, 255, 55, 191]);
        } else {
            assert_eq!(data, &midtones());
        }
    }
}

fn check_pixels(changed: &[u8], expected: [u8; 8]) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(changed))
        .read_info()
        .unwrap();
    let mut out = [0; 8];
    let info = reader.next_frame(&mut out).unwrap();
    assert_eq!((info.width, info.height), (2, 1));
    assert_eq!(out, expected);
}

#[test]
fn an_unknown_color_space_reports_the_original_image_was_kept() {
    let model = material(
        "custom_color",
        "CYCLES",
        [0, 0],
        1,
        Feed::Transfer("ACEScg", 0),
    );
    assert_eq!(model.images.len(), 1);
    assert_eq!(model.images[0].data, midtones());
    assert!(model
        .warnings
        .iter()
        .any(|w| w.contains("unsupported picture color space")));
}

#[test]
fn bump_skips_disabled_maps_and_reports_missing_geometry() {
    for mode in [Normal::BumpZero, Normal::Bump] {
        let m = material(
            &format!("bump_{mode:?}"),
            "CYCLES",
            [0, 0],
            1,
            Feed::NormalMap(mode),
        );
        let p = &m.materials[0];
        assert!(p.normal_texture.is_none());
        assert_eq!(m.images.len(), 1);
        if matches!(mode, Normal::BumpZero) {
            assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        } else {
            assert!(
                m.warnings
                    .iter()
                    .any(|w| w.contains("Bump") && w.contains("UV")),
                "{:?}",
                m.warnings
            );
        }
    }
}

#[test]
fn bump_uses_real_uv_density_and_inversion_in_the_exported_material() {
    for mode in [Normal::BumpSurface, Normal::BumpInverted] {
        let case = format!("bump_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::NormalMap(mode));
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
        assert_eq!(model.triangles(), 1);
        assert_eq!(model.images.len(), 2);
        let m = &model.materials[0];
        assert_eq!(m.normal_scale, 1.);
        let image = &model.images[m.normal_texture.unwrap()];
        let mut reader = png::Decoder::new(std::io::Cursor::new(&image.data))
            .read_info()
            .unwrap();
        let mut pixels = [0; 15];
        let info = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(
            (info.width, info.height, info.color_type),
            (5, 1, png::ColorType::Rgb)
        );
        assert_eq!(pixels[6] > 128, matches!(mode, Normal::BumpInverted));
        assert_eq!(&pixels[7..9], &[128, 255]);
        let (doc, _) = roundtrip_document(&model, &case);
        assert!(doc["materials"][0]["normalTexture"]["index"].is_number());
    }
}

#[test]
fn scalar_images_keep_fixed_companions_and_pack_the_requested_channels() {
    use Channels::*;
    for (channels, factors, pixels) in [
        (DirectRough, (1., 0.32), vec![255, 75, 255, 255, 192, 255]),
        (DirectMetal, (0.47, 1.), vec![255, 255, 75, 255, 255, 192]),
        (DirectAlpha, (1., 0.32), vec![255, 77, 255, 255, 191, 255]),
        (Pair, (1., 1.), vec![255, 54, 18]),
        (Swapped, (1., 1.), vec![255, 255, 0]),
    ] {
        let case = format!("scalar_{channels:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Split(channels));
        let m = &model.materials[0];
        let index = m
            .metal_rough_texture
            .unwrap_or_else(|| panic!("{case}: {:?}", model.warnings));
        assert_eq!((m.roughness, m.metallic), factors, "{case}");
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let mut reader = png::Decoder::new(std::io::Cursor::new(&model.images[index].data))
            .read_info()
            .unwrap();
        let mut bytes = [0; 6];
        let info = reader.next_frame(&mut bytes).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(&bytes[..info.buffer_size()], pixels, "{case}");
        let (doc, _) = roundtrip_document(&model, &case);
        assert!(
            doc["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"]["index"]
                .is_number()
        );
    }
}

#[test]
fn rough_green_reuses_bytes_when_metallic_is_fixed_at_zero() {
    let model = material(
        "green_only",
        "CYCLES",
        [0, 0],
        1,
        Feed::Split(Channels::GreenOnly),
    );
    let m = &model.materials[0];
    assert_eq!(m.metallic, 0.);
    assert_eq!(m.roughness, 1.);
    assert_eq!(m.metal_rough_texture, m.normal_texture);
    assert_eq!(model.images[m.metal_rough_texture.unwrap()].data, BLUE);
    assert!(model.warnings.is_empty(), "{:?}", model.warnings);
}

#[test]
fn bump_respects_the_selected_height_channel_and_constant_gain() {
    let slope = |mode| {
        let case = format!("height_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::NormalMap(mode));
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
        let index = model.materials[0].normal_texture.unwrap();
        let mut reader = png::Decoder::new(std::io::Cursor::new(&model.images[index].data))
            .read_info()
            .unwrap();
        let mut pixels = [0; 15];
        reader.next_frame(&mut pixels).unwrap();
        pixels[6]
    };
    let full = slope(Normal::BumpSurface);
    // Green descends while red rises. Luminance would flip the tilt.
    assert_eq!(slope(Normal::BumpRed), full);
    assert!(slope(Normal::BumpNegative) > slope(Normal::BumpInverted));
    let half = slope(Normal::BumpMultiplied);
    assert!(full < half && half < 128, "{full} {half}");
}

#[test]
fn bump_perturbs_the_normal_input_and_preserves_it_when_disabled() {
    for mode in [Normal::Layered, Normal::LayerZero, Normal::LayerSmall] {
        let case = format!("normal_layer_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::NormalMap(mode));
        let m = &model.materials[0];
        let image = &model.images[m.normal_texture.expect("base normal must survive")];
        assert!(model.warnings.is_empty(), "{:?}", model.warnings);
        assert_eq!(model.images.len(), 2);
        if matches!(mode, Normal::LayerZero) {
            assert_eq!(m.normal_scale, 0.5);
            assert_eq!(image.data[25], 6);
        } else {
            assert_eq!(m.normal_scale, 1.);
            let mut reader = png::Decoder::new(std::io::Cursor::new(&image.data))
                .read_info()
                .unwrap();
            let mut pixels = [0; 15];
            reader.next_frame(&mut pixels).unwrap();
            if matches!(mode, Normal::LayerSmall) {
                // The one-pixel tangent input still carries the height ramp.
                assert_eq!(reader.info().size(), (5, 1));
                assert_ne!(&pixels[..3], &pixels[6..9]);
            } else {
                // Tilt to -X from the height ramp, and to +Y from the base map.
                assert!(
                    pixels[6] < 128 && pixels[7] > 150 && pixels[8] > 230,
                    "{pixels:?}"
                );
            }
        }
        let (doc, _) = roundtrip_document(&model, &case);
        assert!(doc["materials"][0]["normalTexture"]["index"].is_number());
    }
}

#[test]
fn mirrored_height_uses_the_tile_direction_and_expands_only_crossed_axes() {
    for mode in [Normal::MirrorTile, Normal::MirrorCross] {
        let case = format!("mirror_height_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::NormalMap(mode));
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let m = &model.materials[0];
        let data = &model.images[m.normal_texture.unwrap()].data;
        let mut reader = png::Decoder::new(std::io::Cursor::new(data))
            .read_info()
            .unwrap();
        let mut normal = [0; 30];
        let image = reader.next_frame(&mut normal).unwrap();
        let (document, back) = roundtrip(&model, &case);
        assert_eq!(back.texture_settings, m.texture_settings);
        let info = &document["normalTexture"];
        let settings = m
            .texture_settings
            .iter()
            .find(|s| s.role == reze_types::ImportedTextureRole::Normal)
            .unwrap();
        let sampler = settings.sampler.unwrap();
        assert_eq!(sampler.wrap_t, 33648);
        if matches!(mode, Normal::MirrorTile) {
            assert_eq!(image.width, 5);
            assert_eq!(sampler.wrap_s, 33648);
            assert!(info.get("extensions").is_none());
            assert!(normal[6] > 128);
        } else {
            assert_eq!(image.width, 10);
            assert_eq!(sampler.wrap_s, 10497);
            assert_eq!(
                info["extensions"]["KHR_texture_transform"]["scale"],
                serde_json::json!([0.5, 1.])
            );
            assert!(normal[6] < 128 && normal[21] > 128, "{normal:?}");
        }
    }
}

#[test]
fn vector_and_inverse_texture_mapping_keep_exact_uv_positions() {
    use Mapping::*;
    for mode in [
        Vector,
        Inverse,
        InverseUniform,
        InverseReflection,
        InverseAxes,
    ] {
        let case = format!("mapping_{mode:?}");
        let model = material(&case, "CYCLES", [0, 0], 1, Feed::Mapped(mode));
        assert!(model.warnings.is_empty(), "{case}: {:?}", model.warnings);
        let (written, back) = roundtrip(&model, &case);
        assert_eq!(back.texture_settings, model.materials[0].texture_settings);
        let ext = &written["pbrMetallicRoughness"]["baseColorTexture"]["extensions"]
            ["KHR_texture_transform"];
        assert_eq!(
            ext,
            &written["emissiveTexture"]["extensions"]["KHR_texture_transform"]
        );
        let offset = [0, 1].map(|i| ext["offset"][i].as_f64().unwrap_or(0.));
        let scale = [0, 1].map(|i| ext["scale"][i].as_f64().unwrap_or(1.));
        let rotation = ext["rotation"].as_f64().unwrap_or(0.);
        let (s, c) = rotation.sin_cos();
        let (angle, sy) = match mode {
            InverseUniform => (0.37f64, -3.),
            InverseReflection => (0.37, 3.),
            InverseAxes => (0., 2.),
            _ => (std::f64::consts::FRAC_PI_2, 2.),
        };
        let (sin, cos) = angle.sin_cos();
        for (u, v) in [(0., 0.), (1., 1.), (-0.75, 1.25), (0.8, 0.2)] {
            let expected = if matches!(mode, Vector) {
                // The hidden Location socket does not affect direction vectors.
                [-3. * u * cos - sy * v * sin, -3. * u * sin + sy * v * cos]
            } else {
                let (x, y) = (u - 2.25, v - 0.75);
                [(x * cos + y * sin) / -3., (-x * sin + y * cos) / sy]
            };
            let actual = [
                offset[0] + c * scale[0] * u + s * scale[1] * (1. - v),
                1. - offset[1] + s * scale[0] * u - c * scale[1] * (1. - v),
            ];
            for i in 0..2 {
                assert!(
                    (expected[i] - actual[i]).abs() < 2e-6,
                    "{case}: {actual:?} vs {expected:?}"
                );
            }
        }
    }
}
