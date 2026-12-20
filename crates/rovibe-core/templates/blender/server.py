# RoVibe's headless Blender service (docs/BLENDER.md).
#
#   blender -b --factory-startup -P server.py -- <socket> <idle_seconds> <renders_dir> <engine>
#
# Listens on a Unix socket; each connection sends one JSON request line and gets one JSON answer line.
# Requests run one at a time on Blender's main thread. Each agent works in its own scene (`scene` in the
# request), so agents sharing this Blender do not see each other's objects. Exits after <idle_seconds>
# without a request (0: never).

import bpy, sys, os, json, socket, time, traceback, io, contextlib, math, re
from mathutils import Vector

argv = sys.argv[sys.argv.index("--") + 1:]
SOCK, IDLE, RENDERS = argv[0], float(argv[1]), argv[2]
DEFAULT_ENGINE = argv[3] if len(argv) > 3 else "eevee"

ENGINES = {
    "eevee": ["BLENDER_EEVEE", "BLENDER_EEVEE_NEXT"],
    "workbench": ["BLENDER_WORKBENCH"],
    "cycles": ["CYCLES"],
}
VIEWS = {  # azimuth, elevation in degrees (azimuth 0 = camera on +X, 90 = on +Y)
    "iso": (-45, 30), "front": (-90, 5), "back": (90, 5), "right": (0, 5), "left": (180, 5),
    "top": (-90, 89.5), "iso_back": (135, 30),
}
RENDERABLE = ("MESH", "CURVE", "SURFACE", "META", "FONT", "VOLUME", "GREASEPENCIL", "GPENCIL", "POINTCLOUD", "CURVES")


def safe(name):
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", name or "default")[:64] or "default"


def get_scene(name, create=True):
    name = name or "default"
    s = bpy.data.scenes.get(name)
    if s is None and create:
        s = bpy.data.scenes.new(name)
        w = bpy.data.worlds.new(name)
        w.color = (0.05, 0.05, 0.06)
        s.world = w
    return s


@contextlib.contextmanager
def in_scene(s):
    """Makes `s` the scene operators act on."""
    win = bpy.context.window
    if win is not None:
        win.scene = s
        yield
        return
    with bpy.context.temp_override(scene=s, view_layer=s.view_layers[0], collection=s.collection):
        yield


def set_engine(s, engine):
    for e in ENGINES.get(engine, [engine]):
        try:
            s.render.engine = e
            return e
        except TypeError:
            continue
    raise ValueError("unknown render engine %s" % engine)


def bbox(objs):
    lo = Vector((1e30, 1e30, 1e30))
    hi = Vector((-1e30, -1e30, -1e30))
    corners = []
    for o in objs:
        for c in o.bound_box:
            w = o.matrix_world @ Vector(c)
            corners.append(w)
            lo = Vector((min(lo[i], w[i]) for i in range(3)))
            hi = Vector((max(hi[i], w[i]) for i in range(3)))
    return lo, hi, corners


def op_ping(s, req):
    return {"version": bpy.app.version_string, "pid": os.getpid(),
            "scenes": [x.name for x in bpy.data.scenes if x.name != "Scene"]}


def op_exec(s, req):
    out = io.StringIO()
    g = {"bpy": bpy, "scene": s, "Vector": Vector, "math": math, "__name__": "__rovibe__"}
    try:
        with in_scene(s), contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            exec(compile(req["code"], "<agent>", "exec"), g)
    except Exception:
        return {"error": traceback.format_exc(limit=8)[-6000:], "output": out.getvalue()[-20000:]}
    res = g.get("result")
    return {"output": out.getvalue()[-20000:], "result": None if res is None else repr(res)[:20000]}


def op_info(s, req):
    dg = bpy.context.evaluated_depsgraph_get()
    objs = []
    polys_total = 0
    for o in s.objects:
        d = {"name": o.name, "type": o.type,
             "location": [round(v, 4) for v in o.location],
             "rotation": [round(math.degrees(v), 2) for v in o.rotation_euler],
             "scale": [round(v, 4) for v in o.scale],
             "dimensions": [round(v, 4) for v in o.dimensions]}
        if o.parent:
            d["parent"] = o.parent.name
        if o.type == "MESH":
            try:
                n = len(o.evaluated_get(dg).data.polygons)
            except Exception:
                n = len(o.data.polygons)
            d["polygons"] = n
            polys_total += n
            d["materials"] = [m.name for m in o.data.materials if m]
        if o.hide_render:
            d["hidden"] = True
        objs.append(d)
    return {"scene": s.name, "objects": objs, "polygons": polys_total,
            "camera": s.camera.name if s.camera else None,
            "frame": [s.frame_start, s.frame_current, s.frame_end]}


def render_one(s, view, size, engine, yaw, pitch):
    objs = [o for o in s.objects if o.type in RENDERABLE and not o.hide_render]
    use_cam = view == "camera" and s.camera is not None
    if not objs and not use_cam:
        raise ValueError("the scene is empty: nothing to render")
    old = {"camera": s.camera, "engine": s.render.engine, "x": s.render.resolution_x,
           "y": s.render.resolution_y, "pct": s.render.resolution_percentage,
           "fmt": s.render.image_settings.file_format, "path": s.render.filepath,
           "transparent": s.render.film_transparent}
    temp = []
    try:
        if not use_cam:
            az, el = VIEWS.get(view, VIEWS["iso"])
            if yaw is not None:
                az = yaw
            if pitch is not None:
                el = pitch
            lo, hi, corners = bbox(objs)
            center = (lo + hi) / 2
            radius = max((hi - lo).length / 2, 1e-3)
            cd = bpy.data.cameras.new("rovibe_view")
            cam = bpy.data.objects.new("rovibe_view", cd)
            s.collection.objects.link(cam)
            temp.append(cam)
            cd.sensor_fit = "HORIZONTAL"
            cd.clip_start = radius / 1000
            cd.clip_end = radius * 100
            a, e = math.radians(az), math.radians(el)
            d = Vector((math.cos(a) * math.cos(e), math.sin(a) * math.cos(e), math.sin(e)))
            fwd = -d
            up_ref = Vector((0, 0, 1)) if abs(el) < 89 else Vector((0, 1, 0))
            right = fwd.cross(up_ref).normalized()
            up = right.cross(fwd)
            t = math.tan(cd.angle / 2) * 0.84
            dist = radius * 0.1
            for c in corners:
                v = c - center
                z = v.dot(d)
                dist = max(dist, abs(v.dot(right)) / t + z, abs(v.dot(up)) / t + z)
            cam.location = center + d * dist
            cam.rotation_euler = fwd.to_track_quat("-Z", "Y").to_euler()
            s.camera = cam
            if not any(o.type == "LIGHT" for o in s.objects):
                ld = bpy.data.lights.new("rovibe_sun", "SUN")
                ld.energy = 3.0
                sun = bpy.data.objects.new("rovibe_sun", ld)
                sun.rotation_euler = (math.radians(50), math.radians(10), math.radians(az + 30))
                s.collection.objects.link(sun)
                temp.append(sun)
        s.render.resolution_x = s.render.resolution_y = size
        s.render.resolution_percentage = 100
        s.render.film_transparent = False
        s.render.image_settings.file_format = "PNG"
        if s.render.engine == "BLENDER_WORKBENCH" or engine == "workbench":
            s.display.shading.light = "STUDIO"
            s.display.shading.color_type = "TEXTURE"
        folder = os.path.join(RENDERS, safe(s.name))
        os.makedirs(folder, exist_ok=True)
        if not use_cam and (yaw is not None or pitch is not None):
            view = "yaw%d" % round(az) if pitch is None else "yaw%d_pitch%d" % (round(az), round(el))
        path = os.path.join(folder, "%d-%s.png" % (int(time.time() * 1000), safe(view)))
        s.render.filepath = path
        used = None
        errors = []
        for eng in [engine, "workbench"] if engine != "workbench" else ["workbench"]:
            try:
                used = set_engine(s, eng)
                if eng == "cycles":
                    s.cycles.samples = min(s.cycles.samples, 32)
                with in_scene(s):
                    bpy.ops.render.render(write_still=True, scene=s.name)
                if os.path.exists(path):
                    break
                errors.append("%s wrote no image" % eng)
            except Exception as ex:
                errors.append("%s: %s" % (eng, ex))
            used = None
        if used is None:
            raise RuntimeError("render failed: " + "; ".join(errors))
        return {"file": path, "view": view, "engine": used, "fallback": errors or None}
    finally:
        for o in temp:
            data = o.data
            bpy.data.objects.remove(o, do_unlink=True)
            if data is not None and data.users == 0:
                if isinstance(data, bpy.types.Camera):
                    bpy.data.cameras.remove(data)
                elif isinstance(data, bpy.types.Light):
                    bpy.data.lights.remove(data)
        s.camera = old["camera"]
        try:
            s.render.engine = old["engine"]
        except TypeError:
            pass
        s.render.resolution_x, s.render.resolution_y = old["x"], old["y"]
        s.render.resolution_percentage = old["pct"]
        s.render.image_settings.file_format = old["fmt"]
        s.render.filepath = old["path"]
        s.render.film_transparent = old["transparent"]


def op_render(s, req):
    views = req.get("views") or ["iso"]
    size = max(64, min(int(req.get("size") or 640), 2048))
    engine = req.get("engine") or DEFAULT_ENGINE
    out = [render_one(s, v, size, engine, req.get("yaw"), req.get("pitch")) for v in views[:8]]
    return {"renders": out}


def import_file(s, path):
    ext = path.lower().rsplit(".", 1)[-1]
    before = set(bpy.data.objects)
    scenes_before = set(bpy.data.scenes)
    with in_scene(s):
        if ext == "blend":
            with bpy.data.libraries.load(path, link=False) as (src, dst):
                dst.objects = list(src.objects)
            for o in dst.objects:
                if o is not None and o.type != "CAMERA":
                    s.collection.objects.link(o)
        elif ext == "fbx":
            bpy.ops.import_scene.fbx(filepath=path)
        elif ext == "obj":
            bpy.ops.wm.obj_import(filepath=path)
        elif ext in ("glb", "gltf"):
            bpy.ops.import_scene.gltf(filepath=path)
        elif ext == "stl":
            try:
                bpy.ops.wm.stl_import(filepath=path)
            except AttributeError:
                bpy.ops.import_mesh.stl(filepath=path)
        elif ext == "dae":
            bpy.ops.wm.collada_import(filepath=path)
        elif ext in ("usd", "usda", "usdc", "usdz"):
            bpy.ops.wm.usd_import(filepath=path)
        else:
            raise ValueError("cannot import .%s files" % ext)
    new = [o for o in bpy.data.objects if o not in before]
    # Importers link to the active collection; make sure everything new is in this scene.
    for o in new:
        if s.name not in [x.name for x in o.users_scene]:
            s.collection.objects.link(o)
    # Some importers (glTF) add a scene of their own: its objects are now in `s`, drop it.
    for extra in [x for x in bpy.data.scenes if x not in scenes_before and x != s]:
        bpy.data.scenes.remove(extra)
    return [o.name for o in new]


def op_import(s, req):
    if req.get("clear"):
        clear_scene(s)
    return {"objects": import_file(s, req["file"])}


def op_export(s, req):
    path = req["file"]
    ext = path.lower().rsplit(".", 1)[-1]
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with in_scene(s):
        vl = s.view_layers[0]
        for o in vl.objects:
            o.select_set(o.type in RENDERABLE or o.type in ("EMPTY", "ARMATURE"), view_layer=vl)
        if ext in ("glb", "gltf"):
            bpy.ops.export_scene.gltf(filepath=path, export_format="GLB" if ext == "glb" else "GLTF_SEPARATE",
                                      use_selection=True)
        elif ext == "fbx":
            bpy.ops.export_scene.fbx(filepath=path, use_selection=True)
        elif ext == "obj":
            bpy.ops.wm.obj_export(filepath=path, export_selected_objects=True)
        elif ext == "blend":
            bpy.data.libraries.write(path, {s}, fake_user=True)
        else:
            raise ValueError("cannot export .%s (glb, gltf, fbx, obj or blend)" % ext)
    return {"file": path, "bytes": os.path.getsize(path) if os.path.exists(path) else None}


def clear_scene(s):
    for o in list(s.objects):
        bpy.data.objects.remove(o, do_unlink=True)
    for coll in (bpy.data.meshes, bpy.data.materials, bpy.data.cameras, bpy.data.lights, bpy.data.images):
        for b in list(coll):
            if b.users == 0:
                coll.remove(b)


def op_reset(s, req):
    clear_scene(s)
    return {"scene": s.name, "cleared": True}


def op_drop(s, req):
    """Removes the scene entirely (when its agent is gone)."""
    clear_scene(s)
    if len(bpy.data.scenes) > 1:
        bpy.data.scenes.remove(s)
    return {"dropped": True}


# Roblox's limits for an imported mesh (docs/BLENDER.md): beyond them the import fails or Roblox
# simplifies the mesh on its own.
ROBLOX_MAX_TRIS = 20000
ROBLOX_MAX_TEXTURE = 4096
TEXTURE_SANE = 1024
STUD_M = 0.28  # one stud in metres


def op_check(s, req):
    """A model's numbers against Roblox's limits, without rendering: triangles, materials, UVs, broken
    geometry, skin weights, textures, size in studs, origin. A few hundred tokens instead of images."""
    import bmesh
    budget = req.get("max_tris")
    dg = bpy.context.evaluated_depsgraph_get()
    meshes = [o for o in s.objects if o.type == "MESH" and not o.hide_render]
    if not meshes:
        raise ValueError("no mesh in the scene")
    problems, rows, total, images = [], [], 0, {}

    def say(level, obj, what):
        problems.append({"level": level, "object": obj, "what": what})

    for o in meshes:
        me = o.evaluated_get(dg).to_mesh()
        try:
            bm = bmesh.new()
            bm.from_mesh(me)
            tris = sum(len(f.verts) - 2 for f in bm.faces)
            non_manifold = sum(1 for e in bm.edges if len(e.link_faces) > 2)
            boundary = sum(1 for e in bm.edges if len(e.link_faces) == 1)
            loose = sum(1 for v in bm.verts if not v.link_edges)
            zero = sum(1 for f in bm.faces if f.calc_area() < 1e-10)
            uv_out = 0
            uv_n = 0
            if bm.loops.layers.uv:
                lay = bm.loops.layers.uv.active
                for f in bm.faces:
                    for l in f.loops:
                        u, v = l[lay].uv
                        uv_n += 1
                        if u < -1e-4 or u > 1.0001 or v < -1e-4 or v > 1.0001:
                            uv_out += 1
            bm.free()
        finally:
            o.evaluated_get(dg).to_mesh_clear()
        mats = [m for m in o.data.materials if m]
        groups = len(o.vertex_groups)
        influences = 0
        if groups:
            influences = max((sum(1 for g in v.groups if g.weight > 1e-4) for v in o.data.vertices), default=0)
        total += tris
        row = {"name": o.name, "tris": tris, "materials": len(mats), "uv_maps": len(o.data.uv_layers)}
        for k, v in (("non_manifold_edges", non_manifold), ("open_edges", boundary), ("loose_verts", loose),
                     ("zero_area_faces", zero), ("max_bone_influences", influences)):
            if v:
                row[k] = v
        if uv_n and uv_out:
            row["uv_outside_0_1"] = round(uv_out / uv_n, 3)
        rows.append(row)
        if tris > ROBLOX_MAX_TRIS:
            say("error", o.name, "%d triangles: Roblox takes at most %d per mesh (decimate or split)" % (tris, ROBLOX_MAX_TRIS))
        if len(mats) > 1:
            say("warn", o.name, "%d materials: Roblox gives a mesh one material (SurfaceAppearance); bake them into one texture or split by material" % len(mats))
        if not o.data.uv_layers:
            say("error", o.name, "no UV map: textures cannot be applied")
        elif len(o.data.uv_layers) > 1:
            say("warn", o.name, "%d UV maps: Roblox reads only the first" % len(o.data.uv_layers))
        if uv_n and uv_out:
            say("warn", o.name, "%.0f%% of UVs outside 0-1 (tiling is lost in Roblox)" % (100.0 * uv_out / uv_n))
        if non_manifold:
            say("error", o.name, "%d non-manifold edges (more than two faces on an edge)" % non_manifold)
        if loose:
            say("warn", o.name, "%d loose vertices" % loose)
        if zero:
            say("warn", o.name, "%d faces with no area" % zero)
        if influences > 4:
            say("error", o.name, "up to %d bone influences on a vertex: Roblox takes 4" % influences)
        if any(abs(v - 1.0) > 1e-4 for v in o.scale) or any(v < 0 for v in o.scale):
            say("warn", o.name, "scale not applied (%s): apply it before export" % ", ".join("%.3g" % v for v in o.scale))
        for m in mats:
            if m.use_nodes:
                for n in m.node_tree.nodes:
                    if n.type == "TEX_IMAGE" and n.image is not None:
                        images[n.image.name] = tuple(n.image.size)
    for name, (w, h) in images.items():
        if max(w, h) > ROBLOX_MAX_TEXTURE:
            say("error", name, "texture %dx%d: Roblox takes at most %d" % (w, h, ROBLOX_MAX_TEXTURE))
        elif max(w, h) > TEXTURE_SANE:
            say("warn", name, "texture %dx%d: 1024 is enough for most props" % (w, h))
    if budget and total > budget:
        say("error", None, "%d triangles in all, over the budget of %d" % (total, budget))
    lo, hi, _ = bbox(meshes)
    size = hi - lo
    centre = (lo + hi) / 2
    origin = {"x": round(centre.x, 3), "y": round(centre.y, 3), "bottom_z": round(lo.z, 3)}
    if abs(lo.z) > max(0.02, 0.05 * size.z):
        say("warn", None, "the model's bottom is at z=%.3f: put it on the ground (z=0) so it sits on the floor in Roblox" % lo.z)
    if max(abs(centre.x), abs(centre.y)) > max(0.02, 0.05 * max(size.x, size.y)):
        say("warn", None, "not centred on the origin (x=%.3f, y=%.3f): Roblox pivots around it" % (centre.x, centre.y))
    errors = sum(1 for p in problems if p["level"] == "error")
    return {
        "ok": errors == 0,
        "errors": errors,
        "warnings": len(problems) - errors,
        "triangles": total,
        "meshes": len(meshes),
        "size_m": [round(v, 3) for v in size],
        "size_studs": [round(v / STUD_M, 1) for v in size],
        "origin": origin,
        "textures": {k: list(v) for k, v in list(images.items())[:12]},
        "objects": rows[:30],
        "problems": problems[:40],
    }


OPS = {"ping": op_ping, "exec": op_exec, "info": op_info, "render": op_render, "import": op_import,
       "export": op_export, "reset": op_reset, "drop": op_drop, "check": op_check}


def handle(conn):
    """Answers one request. Returns (keep running, counts as activity): a status ping does not
    keep Blender alive, so a window polling it still lets it stop when idle."""
    conn.settimeout(30)
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = conn.recv(65536)
        if not chunk:
            break
        buf += chunk
    op = None
    try:
        req = json.loads(buf.decode("utf-8"))
        op = req.get("op")
        if op == "quit":
            conn.sendall(b'{"bye":true}\n')
            return False, True
        fn = OPS.get(op)
        if fn is None:
            ans = {"error": "unknown op %r" % op}
        else:
            s = get_scene(req.get("scene"), create=op not in ("ping", "drop"))
            if s is None and op == "ping":
                ans = fn(None, req)
            elif s is None:
                ans = {"error": "no scene %r" % req.get("scene")}
            else:
                ans = fn(s, req)
    except ValueError as e:
        # Expected refusals (empty scene, unknown format…): the message is enough.
        ans = {"error": "ValueError: %s" % e}
    except Exception:
        ans = {"error": traceback.format_exc(limit=6)[-6000:]}
    try:
        conn.settimeout(None)
        conn.sendall((json.dumps(ans) + "\n").encode("utf-8"))
    except OSError:
        pass
    return True, op != "ping"


def main():
    # The factory scene's cube, camera and light are not anyone's.
    for o in list(bpy.data.objects):
        bpy.data.objects.remove(o, do_unlink=True)
    try:
        os.unlink(SOCK)
    except FileNotFoundError:
        pass
    os.makedirs(RENDERS, exist_ok=True)
    srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    srv.bind(SOCK)
    os.chmod(SOCK, 0o600)
    srv.listen(16)
    srv.settimeout(1.0)
    print("ROVIBE_BLENDER_READY %s" % bpy.app.version_string, flush=True)
    last = time.time()
    running = True
    while running:
        try:
            conn, _ = srv.accept()
        except socket.timeout:
            if IDLE > 0 and time.time() - last > IDLE:
                print("ROVIBE_BLENDER_IDLE_EXIT", flush=True)
                break
            continue
        with conn:
            running, active = handle(conn)
        if active:
            last = time.time()
    srv.close()
    try:
        os.unlink(SOCK)
    except OSError:
        pass


main()
