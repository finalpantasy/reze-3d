# blender -b --factory-startup -P cycles.py -- JOB.json OUT.exr SAMPLES NOISE REPEATS CLEAN(0|1)
# Draws a job written by `reze film --job` with Cycles, as light values, and prints the seconds of each repeat.
import bpy, json, math, sys, time
from mathutils import Matrix, Vector
job, out, samples, noise, repeats, clean = sys.argv[sys.argv.index("--") + 1:]
j = json.load(open(job))
z = lambda v: Vector((v[0], -v[2], v[1]))
bpy.ops.wm.read_factory_settings(use_empty=True)
bpy.ops.import_scene.gltf(filepath=j["file"])
s = bpy.context.scene
s.render.engine = "CYCLES"
p = bpy.context.preferences.addons["cycles"].preferences
p.compute_device_type = "OPTIX"
p.get_devices()
for d in p.devices: d.use = d.type == "OPTIX"
c = s.cycles
c.device = "GPU"; c.samples = int(samples); c.use_adaptive_sampling = float(noise) > 0; c.adaptive_threshold = float(noise)
c.max_bounces = j["bounces"]; c.diffuse_bounces = c.glossy_bounces = c.transmission_bounces = j["bounces"]; c.transparent_max_bounces = 32
c.use_denoising = clean == "1"; c.denoiser = "OPENIMAGEDENOISE"; c.denoising_use_gpu = True
s.render.use_persistent_data = True
s.render.resolution_x, s.render.resolution_y = j["size"]; s.render.resolution_percentage = 100
cam = bpy.data.cameras.new("c"); o = bpy.data.objects.new("c", cam); s.collection.objects.link(o); s.camera = o
r, u, f, e = z(j["right"]), z(j["up"]), z(j["fwd"]), z(j["eye"])
o.matrix_world = Matrix(((r.x, u.x, -f.x, e.x), (r.y, u.y, -f.y, e.y), (r.z, u.z, -f.z, e.z), (0, 0, 0, 1)))
cam.lens = j["lens_mm"]; cam.sensor_width = 36; cam.sensor_fit = "HORIZONTAL"; cam.clip_start = 0.01; cam.clip_end = 1e5
w = bpy.data.worlds.new("w"); s.world = w; w.use_nodes = True; n = w.node_tree
t = n.nodes.new("ShaderNodeTexEnvironment"); t.image = bpy.data.images.load(j["env"]); t.image.colorspace_settings.name = "Linear Rec.709"
b = next(x for x in n.nodes if x.type == "BACKGROUND"); n.links.new(t.outputs[0], b.inputs[0])
if j["sun"]:
    l = bpy.data.lights.new("s", "SUN"); q = max(j["sun"]["light"]); l.energy = q; l.color = [v / q for v in j["sun"]["light"]]; l.angle = 2 * j["sun"]["half_angle"]
    k = bpy.data.objects.new("s", l); s.collection.objects.link(k); k.rotation_mode = "QUATERNION"; k.rotation_quaternion = z(j["sun"]["dir"]).to_track_quat("Z", "Y")
if j["ground"]:
    bpy.ops.mesh.primitive_plane_add(size=6000, location=(0, 0, j["ground"]["y"]))
    m = bpy.data.materials.new("g"); m.use_nodes = True; x = next(v for v in m.node_tree.nodes if v.type == "BSDF_PRINCIPLED")
    x.inputs["Base Color"].default_value = (*j["ground"]["color"], 1); x.inputs["Roughness"].default_value = j["ground"]["rough"]; bpy.context.object.data.materials.append(m)
i = s.render.image_settings; i.file_format = "OPEN_EXR"; i.color_mode = "RGB"; i.color_depth = "32"
s.render.filepath = out
for k in range(int(repeats)):
    c.seed = k; t0 = time.perf_counter(); bpy.ops.render.render(write_still=k == 0); print(f"CYCLES {time.perf_counter() - t0:.3f} s", flush=True)
