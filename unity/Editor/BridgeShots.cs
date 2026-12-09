// Agent-Unity Bridge. Scene captures without Play mode: a camera, the Scene view, or several angles around an object.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace AgentBridge
{
    /// <summary>
    /// Renders cameras straight into a texture, so it needs no Game view repaint, no Play mode and no GPU (it works
    /// on software OpenGL under Xvfb). Angles look at a target object (or the bounds of the open scenes) from
    /// front, back, left, right, top, bottom, iso or any azimuth/elevation; --isolate (and every prefab asset)
    /// renders a copy alone in a preview scene, so the open scene is never touched. Every image is checked: a flat
    /// one (black, or one color) fails the command.
    /// </summary>
    internal static class BridgeShots
    {
        public sealed class Options
        {
            public string Path;
            public string Camera;
            public bool SceneView;
            public string Angles;
            public string Target;
            public bool Sheet;
            public bool Isolate;
            public int Width;
            public int Height;
            public float Simulate;
        }

        public sealed class Shot
        {
            public string Label;
            public string Path;
            public int Width;
            public int Height;
            public string Problem;
            public string Stats;
        }

        private static readonly string[] NamedAngles = { "front", "back", "left", "right", "side", "top", "bottom", "iso" };

        /// <summary>The screenshot command when it has --camera, --scene-view, --angles or --target.</summary>
        public static void Run(RunningState s)
        {
            BridgeRequest r = s.request;
            var options = new Options
            {
                Path = r.path,
                Camera = r.camera,
                SceneView = r.sceneView,
                Angles = r.angles,
                Target = r.target,
                Sheet = r.sheet,
                Isolate = r.isolate,
                Width = r.width,
                Height = r.height,
                Simulate = r.simulate,
            };

            List<Shot> shots;
            try
            {
                shots = Capture(options, s.notes);
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException)
            {
                Bridge.Finish("error", e.Message);
                return;
            }

            var text = new StringBuilder();
            foreach (Shot shot in shots)
            {
                s.files.Add(shot.Path);
                text.Append($"{shot.Label}: {shot.Path} ({shot.Width}x{shot.Height}, {shot.Stats}){(shot.Problem != null ? " LOOKS EMPTY: " + shot.Problem : "")}\n");
            }

            s.returnValue = text.ToString().TrimEnd();
            Shot first = shots[0];
            r.path = first.Path;
            r.width = first.Width;
            r.height = first.Height;
            List<Shot> empty = shots.Where(x => x.Problem != null).ToList();
            if (empty.Count > 0)
            {
                Bridge.Finish("failed", $"{empty.Count} of {shots.Count} image(s) look empty ({empty[0].Label}: {empty[0].Problem}); check the camera, the target and the lights");
                return;
            }

            Bridge.Finish("ok", shots.Count == 1 ? $"{first.Width}x{first.Height} PNG, {first.Label}: {first.Path}" : $"{shots.Count} PNGs ({string.Join(", ", shots.Select(x => x.Label))})");
        }

        /// <summary>Renders and writes the PNGs; returns one entry per file (the contact sheet last).</summary>
        public static List<Shot> Capture(Options o, List<string> notes)
        {
            if (string.IsNullOrEmpty(o.Path))
            {
                throw new ArgumentException("screenshot needs an output path");
            }

            string path = System.IO.Path.GetFullPath(System.IO.Path.IsPathRooted(o.Path) ? o.Path : System.IO.Path.Combine(Bridge.ProjectRoot, o.Path));
            if (!path.EndsWith(".png", StringComparison.OrdinalIgnoreCase))
            {
                path += ".png";
            }

            Directory.CreateDirectory(System.IO.Path.GetDirectoryName(path) ?? Bridge.ProjectRoot);
            bool angled = !string.IsNullOrEmpty(o.Angles) || !string.IsNullOrEmpty(o.Target);
            if (angled && (!string.IsNullOrEmpty(o.Camera) || o.SceneView))
            {
                throw new ArgumentException("choose one: --camera NAME, --scene-view, or --angles/--target");
            }

            if (!angled)
            {
                int w = o.Width > 0 ? o.Width : 1280;
                int h = o.Height > 0 ? o.Height : 720;
                return new List<Shot> { o.SceneView ? SceneViewShot(path, w, h) : CameraShot(o.Camera, path, w, h) };
            }

            return AngleShots(o, path, notes);
        }

        // =============================================================================================================
        // One camera, or the Scene view
        // =============================================================================================================

        private static Shot CameraShot(string name, string path, int width, int height)
        {
            Camera camera = FindCamera(name);
            RenderTexture previous = camera.targetTexture;
            Texture2D image;
            try
            {
                image = Render(camera, width, height);
            }
            finally
            {
                camera.targetTexture = previous;
            }

            return Save(image, path, "camera " + camera.name);
        }

        private static Camera FindCamera(string name)
        {
            if (string.IsNullOrEmpty(name) || name.Equals("main", StringComparison.OrdinalIgnoreCase))
            {
                return Camera.main ?? throw new InvalidOperationException("no camera tagged MainCamera in the open scenes; pass --camera NAME or --scene-view");
            }

            foreach (GameObject go in Kit.Matches(name))
            {
                if (go.TryGetComponent(out Camera found))
                {
                    return found;
                }
            }

            string known = string.Join(", ", Resources.FindObjectsOfTypeAll<Camera>()
                .Where(c => c.gameObject.scene.IsValid() && (c.hideFlags & HideFlags.HideAndDontSave) == 0)
                .Select(c => Kit.Path(c.transform)).Take(20));
            throw new InvalidOperationException($"no camera '{name}' in the open scenes. Cameras: {(known.Length > 0 ? known : "none")}");
        }

        private static Shot SceneViewShot(string path, int width, int height)
        {
            SceneView view = SceneView.lastActiveSceneView ?? SceneView.sceneViews.OfType<SceneView>().FirstOrDefault();
            if (view == null || view.camera == null)
            {
                throw new InvalidOperationException("no Scene view is open in the editor (open one, or use --camera NAME)");
            }

            Camera source = view.camera;
            Camera camera = TempCamera(null);
            try
            {
                camera.transform.SetPositionAndRotation(source.transform.position, source.transform.rotation);
                camera.orthographic = source.orthographic;
                camera.orthographicSize = source.orthographicSize;
                camera.fieldOfView = source.fieldOfView;
                camera.nearClipPlane = source.nearClipPlane;
                camera.farClipPlane = source.farClipPlane;
                return Save(Render(camera, width, height), path, "scene view");
            }
            finally
            {
                UnityEngine.Object.DestroyImmediate(camera.gameObject);
            }
        }

        // =============================================================================================================
        // Angles around a target or the scene
        // =============================================================================================================

        private struct View
        {
            public string Label;
            public Vector3 Direction;
            public Vector3 Up;
        }

        private static List<Shot> AngleShots(Options o, string path, List<string> notes)
        {
            List<string> names = string.IsNullOrEmpty(o.Angles)
                ? new List<string> { "iso" }
                : o.Angles.ToLowerInvariant() == "all"
                    ? new List<string> { "front", "back", "left", "right", "top", "iso" }
                    : o.Angles.Split(new[] { ',', ' ' }, StringSplitOptions.RemoveEmptyEntries).Select(a => a.Trim().ToLowerInvariant()).ToList();
            int width = o.Width > 0 ? o.Width : 640;
            int height = o.Height > 0 ? o.Height : (o.Width > 0 ? o.Width : 640);

            Scene preview = default;
            bool isolated = false;
            GameObject root = null;
            Camera camera = null;
            var shots = new List<Shot>();
            var images = new List<Texture2D>();
            try
            {
                Quaternion basis;
                Bounds bounds;
                string about;
                if (string.IsNullOrEmpty(o.Target))
                {
                    if (o.Isolate)
                    {
                        throw new ArgumentException("--isolate needs --target OBJECT or a prefab path");
                    }

                    bounds = SceneBounds() ?? throw new InvalidOperationException("no renderers in the open scenes: open a scene, or pass --target OBJECT");
                    // The scene from where a default camera stands (at -Z, looking along +Z).
                    basis = Quaternion.Euler(0, 180, 0);
                    about = "the open scenes";
                }
                else
                {
                    GameObject target = ResolveTarget(o.Target, out bool isAsset);
                    isolated = o.Isolate || isAsset;
                    if (isolated)
                    {
                        preview = EditorSceneManager.NewPreviewScene();
                        root = CloneInto(target, preview, isAsset);
                        root.transform.position = Vector3.zero;
                        AddPreviewLights(preview);
                        target = root;
                    }

                    if (o.Simulate > 0 && EditorApplication.isPlaying && !isolated)
                    {
                        notes.Add("Play mode: the particles already play, --simulate was skipped (add --isolate to simulate a copy)");
                    }
                    else if (o.Simulate > 0)
                    {
                        foreach (ParticleSystem ps in target.GetComponentsInChildren<ParticleSystem>())
                        {
                            ps.Simulate(o.Simulate, false, true);
                        }
                    }

                    bounds = (o.Simulate > 0 ? ParticleBounds(target) : null) ?? ObjectBounds(target, o.Simulate > 0);
                    basis = Quaternion.Euler(0, target.transform.eulerAngles.y, 0);
                    about = (isAsset ? "" : Kit.Path(target.transform)) + (isAsset ? o.Target : "") + (isolated ? " (isolated)" : "");
                }

                camera = TempCamera(isolated ? (Scene?) preview : null);
                float radius = Mathf.Max(bounds.extents.magnitude, 0.05f);
                float aspect = (float) width / height;
                camera.fieldOfView = 30f;
                float halfV = camera.fieldOfView * 0.5f * Mathf.Deg2Rad;
                float halfH = Mathf.Atan(Mathf.Tan(halfV) * aspect);
                float distance = radius / Mathf.Sin(Mathf.Min(halfV, halfH)) * 1.02f;
                camera.nearClipPlane = Mathf.Max(0.01f, (distance - radius) * 0.5f);
                camera.farClipPlane = isolated ? distance + radius * 4 : Mathf.Max(camera.farClipPlane, distance + radius * 4);
                notes.Add($"angles around {about}: center {Vec(bounds.center)}, size {Vec(bounds.size)}, camera distance {distance:0.##}");
                if (bounds.size.y < 0.05f * Mathf.Max(bounds.size.x, bounds.size.z))
                {
                    notes.Add("the target is flat (a ground plane or a sprite): front, back, left and right see it edge-on; use top or iso");
                }

                foreach (string name in names)
                {
                    View view = ViewFor(name, basis);
                    camera.transform.position = bounds.center + view.Direction * distance;
                    camera.transform.rotation = Quaternion.LookRotation(-view.Direction, view.Up);
                    Texture2D image = Render(camera, width, height);
                    string file = names.Count == 1 ? path : Suffixed(path, view.Label.Replace('/', '_'));
                    Shot shot = Save(image, file, view.Label, keep: o.Sheet);
                    shots.Add(shot);
                    if (o.Sheet)
                    {
                        images.Add(image);
                    }
                }

                if (o.Sheet && images.Count > 1)
                {
                    Texture2D sheet = ContactSheet(images, shots.Select(x => x.Label).ToList());
                    shots.Add(Save(sheet, Suffixed(path, "sheet"), "sheet"));
                }
            }
            finally
            {
                foreach (Texture2D image in images)
                {
                    UnityEngine.Object.DestroyImmediate(image);
                }

                if (camera != null)
                {
                    UnityEngine.Object.DestroyImmediate(camera.gameObject);
                }

                if (preview.IsValid())
                {
                    EditorSceneManager.ClosePreviewScene(preview);
                }
                else if (o.Simulate > 0 && !string.IsNullOrEmpty(o.Target))
                {
                    // Particles simulated in the open scene: back to how they were (stopped, nothing emitted).
                    try
                    {
                        foreach (ParticleSystem ps in ResolveTarget(o.Target, out _).GetComponentsInChildren<ParticleSystem>())
                        {
                            ps.Clear(false);
                        }
                    }
                    catch (Exception)
                    {
                        // The target was not found; nothing was simulated.
                    }
                }
            }

            return shots;
        }

        private static View ViewFor(string name, Quaternion basis)
        {
            Vector3 f = basis * Vector3.forward;
            Vector3 r = basis * Vector3.right;
            Vector3 u = Vector3.up;
            switch (name)
            {
                case "front": return new View { Label = "front", Direction = f, Up = u };
                case "back": return new View { Label = "back", Direction = -f, Up = u };
                case "right":
                case "side": return new View { Label = name, Direction = r, Up = u };
                case "left": return new View { Label = "left", Direction = -r, Up = u };
                case "top": return new View { Label = "top", Direction = u, Up = f };
                case "bottom": return new View { Label = "bottom", Direction = -u, Up = f };
                case "iso": return Orbit("iso", 45, 30, f, r, u);
            }

            // AZIMUTH/ELEVATION in degrees: 0/0 is the front, 90/0 the right side, 0/90 the top.
            string[] parts = name.Split('/');
            if (parts.Length == 2 && float.TryParse(parts[0], NumberStyles.Float, CultureInfo.InvariantCulture, out float azimuth) &&
                float.TryParse(parts[1], NumberStyles.Float, CultureInfo.InvariantCulture, out float elevation))
            {
                return Orbit(name, azimuth, Mathf.Clamp(elevation, -89.9f, 89.9f), f, r, u);
            }

            throw new ArgumentException($"unknown angle '{name}' ({string.Join(", ", NamedAngles)}, all, or AZIMUTH/ELEVATION in degrees such as 30/20)");
        }

        private static View Orbit(string label, float azimuth, float elevation, Vector3 f, Vector3 r, Vector3 u)
        {
            float a = azimuth * Mathf.Deg2Rad;
            float e = elevation * Mathf.Deg2Rad;
            Vector3 flat = f * Mathf.Cos(a) + r * Mathf.Sin(a);
            return new View { Label = label, Direction = (flat * Mathf.Cos(e) + u * Mathf.Sin(e)).normalized, Up = u };
        }

        /// <summary>A scene object (name or path end, as Kit.Find) or a prefab asset path; isAsset for the latter.</summary>
        private static GameObject ResolveTarget(string target, out bool isAsset)
        {
            isAsset = false;
            if (target.StartsWith("Assets/", StringComparison.Ordinal) || target.StartsWith("Packages/", StringComparison.Ordinal))
            {
                var asset = AssetDatabase.LoadAssetAtPath<GameObject>(target);
                if (asset == null)
                {
                    throw new ArgumentException($"no prefab or model at '{target}'");
                }

                isAsset = true;
                return asset;
            }

            GameObject found = Kit.Find(target);
            if (found == null)
            {
                throw new ArgumentException($"no object '{target}' in the open scenes (a prefab asset needs its path: Assets/.../X.prefab)");
            }

            return found;
        }

        /// <summary>
        /// A copy in the preview scene, made under an inactive parent there: the open scene never holds (or is dirtied
        /// by) it, and its scripts are removed before it wakes, so no game code runs (in Play mode an Awake could
        /// register with the game). What is left is what renders: meshes, skins, sprites, particles, animators.
        /// </summary>
        private static GameObject CloneInto(GameObject source, Scene scene, bool isAsset)
        {
            var holder = new GameObject("AgentBridge Isolate");
            SceneManager.MoveGameObjectToScene(holder, scene);
            holder.SetActive(false);
            // A plain copy, also of a prefab asset (not a prefab instance), so its scripts can be removed.
            GameObject clone = UnityEngine.Object.Instantiate(source, holder.transform, !isAsset);
            clone.name = source.name;
            foreach (MonoBehaviour script in clone.GetComponentsInChildren<MonoBehaviour>(true).Reverse())
            {
                try
                {
                    UnityEngine.Object.DestroyImmediate(script);
                }
                catch (Exception)
                {
                    // Required by another component: it stays, inactive scripts in edit mode do nothing anyway.
                }
            }

            clone.SetActive(true);
            holder.SetActive(true);
            return clone;
        }

        private static void AddPreviewLights(Scene scene)
        {
            void Light(string name, Vector3 euler, float intensity)
            {
                var go = new GameObject(name);
                SceneManager.MoveGameObjectToScene(go, scene);
                go.transform.rotation = Quaternion.Euler(euler);
                var light = go.AddComponent<Light>();
                light.type = LightType.Directional;
                light.intensity = intensity;
                light.shadows = LightShadows.None;
            }

            Light("Key Light", new Vector3(50, -30, 0), 1.1f);
            Light("Fill Light", new Vector3(20, 150, 0), 0.5f);
        }

        private static bool Counts(Renderer r, bool particles)
        {
            if (!r.enabled || !r.gameObject.activeInHierarchy)
            {
                return false;
            }

            bool effect = r is ParticleSystemRenderer || r is TrailRenderer || r is LineRenderer;
            return particles || !effect;
        }

        private static Bounds ObjectBounds(GameObject go, bool particles)
        {
            List<Renderer> renderers = go.GetComponentsInChildren<Renderer>().Where(r => Counts(r, particles)).ToList();
            if (renderers.Count == 0)
            {
                renderers = go.GetComponentsInChildren<Renderer>().Where(r => r.enabled).ToList();
            }

            if (renderers.Count > 0)
            {
                Bounds b = renderers[0].bounds;
                foreach (Renderer r in renderers.Skip(1))
                {
                    b.Encapsulate(r.bounds);
                }

                return b;
            }

            Collider[] colliders = go.GetComponentsInChildren<Collider>();
            if (colliders.Length > 0)
            {
                Bounds b = colliders[0].bounds;
                foreach (Collider c in colliders.Skip(1))
                {
                    b.Encapsulate(c.bounds);
                }

                return b;
            }

            return new Bounds(go.transform.position, Vector3.one);
        }

        /// <summary>Where the simulated particles really are (renderer bounds of a particle system are far too big).</summary>
        private static Bounds? ParticleBounds(GameObject go)
        {
            Bounds? total = null;
            foreach (ParticleSystem ps in go.GetComponentsInChildren<ParticleSystem>())
            {
                var particles = new ParticleSystem.Particle[ps.particleCount];
                int count = ps.GetParticles(particles);
                bool local = ps.main.simulationSpace == ParticleSystemSimulationSpace.Local;
                for (int i = 0; i < count; i++)
                {
                    Vector3 position = local ? ps.transform.TransformPoint(particles[i].position) : particles[i].position;
                    float size = particles[i].GetCurrentSize3D(ps).magnitude;
                    var b = new Bounds(position, Vector3.one * size);
                    if (total.HasValue)
                    {
                        Bounds t = total.Value;
                        t.Encapsulate(b);
                        total = t;
                    }
                    else
                    {
                        total = b;
                    }
                }
            }

            return total;
        }

        private static Bounds? SceneBounds()
        {
            Bounds? total = null;
            void Add(Bounds b)
            {
                if (total.HasValue)
                {
                    Bounds t = total.Value;
                    t.Encapsulate(b);
                    total = t;
                }
                else
                {
                    total = b;
                }
            }

            foreach (Renderer r in Kit.All().Select(t => t.GetComponent<Renderer>()).Where(r => r != null && Counts(r, false)))
            {
                Add(r.bounds);
            }

            foreach (Terrain terrain in Kit.All().Select(t => t.GetComponent<Terrain>()).Where(t => t != null && t.isActiveAndEnabled && t.terrainData != null))
            {
                Add(new Bounds(terrain.transform.position + terrain.terrainData.size * 0.5f, terrain.terrainData.size));
            }

            return total;
        }

        // =============================================================================================================
        // Rendering, checking, saving
        // =============================================================================================================

        /// <summary>A hidden camera that never lands in a saved scene; looks like the main camera when there is one.</summary>
        private static Camera TempCamera(Scene? scene)
        {
            GameObject go = EditorUtility.CreateGameObjectWithHideFlags("AgentBridge Shot Camera", HideFlags.HideAndDontSave, typeof(Camera));
            var camera = go.GetComponent<Camera>();
            Camera main = Camera.main;
            if (main != null && scene == null)
            {
                camera.CopyFrom(main);
                camera.targetTexture = null;
                CopyPipelineData(main, camera);
            }
            else
            {
                camera.clearFlags = scene == null ? CameraClearFlags.Skybox : CameraClearFlags.SolidColor;
                camera.backgroundColor = new Color(0.32f, 0.33f, 0.36f, 1f);
            }

            if (scene.HasValue)
            {
                SceneManager.MoveGameObjectToScene(go, scene.Value);
                camera.scene = scene.Value;
                camera.clearFlags = CameraClearFlags.SolidColor;
                camera.backgroundColor = new Color(0.32f, 0.33f, 0.36f, 1f);
            }

            camera.enabled = false;
            return camera;
        }

        /// <summary>The render pipeline's per-camera settings (URP or HDRP additional camera data): post-processing and the renderer.</summary>
        private static void CopyPipelineData(Camera from, Camera to)
        {
            foreach (Component c in from.GetComponents<Component>())
            {
                if (c == null || !c.GetType().Name.EndsWith("AdditionalCameraData", StringComparison.Ordinal))
                {
                    continue;
                }

                try
                {
                    Component copy = to.GetComponent(c.GetType()) ?? to.gameObject.AddComponent(c.GetType());
                    EditorUtility.CopySerialized(c, copy);
                }
                catch (Exception)
                {
                    // The pipeline's defaults are fine too.
                }
            }
        }

        private static Texture2D Render(Camera camera, int width, int height)
        {
            var target = new RenderTexture(width, height, 24, RenderTextureFormat.ARGB32) { antiAliasing = 1 };
            RenderTexture active = RenderTexture.active;
            try
            {
                camera.targetTexture = target;
                camera.aspect = (float) width / height;
                camera.Render();
                RenderTexture.active = target;
                var image = new Texture2D(width, height, TextureFormat.RGBA32, false);
                image.ReadPixels(new Rect(0, 0, width, height), 0, 0);
                // Opaque, as the Game view shows it: a clear color with alpha 0 would save as a transparent PNG.
                Color32[] pixels = image.GetPixels32();
                for (int i = 0; i < pixels.Length; i++)
                {
                    pixels[i].a = 255;
                }

                image.SetPixels32(pixels);
                image.Apply();
                return image;
            }
            finally
            {
                camera.targetTexture = null;
                camera.ResetAspect();
                RenderTexture.active = active;
                target.Release();
                UnityEngine.Object.DestroyImmediate(target);
            }
        }

        private static Shot Save(Texture2D image, string path, string label, bool keep = false)
        {
            try
            {
                Bridge.TryDelete(path);
                File.WriteAllBytes(path, image.EncodeToPNG());
                string problem = Check(image, out string stats);
                return new Shot { Label = label, Path = path, Width = image.width, Height = image.height, Problem = problem, Stats = stats };
            }
            finally
            {
                if (!keep)
                {
                    UnityEngine.Object.DestroyImmediate(image);
                }
            }
        }

        /// <summary>Null when the image has content; otherwise why it looks empty. Stats: mean brightness and spread.</summary>
        public static string Check(Texture2D image, out string stats)
        {
            Color32[] pixels = image.GetPixels32();
            double sum = 0, squares = 0;
            Color32 corner = pixels[0];
            int differ = 0;
            int step = Math.Max(1, pixels.Length / 200000);
            int n = 0;
            for (int i = 0; i < pixels.Length; i += step)
            {
                Color32 p = pixels[i];
                double l = 0.299 * p.r + 0.587 * p.g + 0.114 * p.b;
                sum += l;
                squares += l * l;
                n++;
                if (Math.Abs(p.r - corner.r) + Math.Abs(p.g - corner.g) + Math.Abs(p.b - corner.b) > 24)
                {
                    differ++;
                }
            }

            double mean = sum / n;
            double spread = Math.Sqrt(Math.Max(0, squares / n - mean * mean));
            double content = 100.0 * differ / n;
            stats = $"brightness {mean:0}, contrast {spread:0.0}, {content:0}% differs from the corner";
            if (mean < 2 && spread < 2)
            {
                return "all black";
            }

            if (spread < 1.0 && content < 0.5)
            {
                return "one flat color";
            }

            return null;
        }

        private static string Suffixed(string path, string suffix)
        {
            string dir = System.IO.Path.GetDirectoryName(path) ?? "";
            return System.IO.Path.Combine(dir, System.IO.Path.GetFileNameWithoutExtension(path) + "_" + suffix + ".png");
        }

        private static string Vec(Vector3 v)
        {
            return string.Format(CultureInfo.InvariantCulture, "({0:0.##}, {1:0.##}, {2:0.##})", v.x, v.y, v.z);
        }

        // =============================================================================================================
        // Contact sheet
        // =============================================================================================================

        private static Texture2D ContactSheet(List<Texture2D> tiles, List<string> labels)
        {
            int tileW = tiles.Max(t => t.width);
            int tileH = tiles.Max(t => t.height);
            int cols = Mathf.CeilToInt(Mathf.Sqrt(tiles.Count));
            int rows = Mathf.CeilToInt((float) tiles.Count / cols);
            const int pad = 4;
            int scale = Mathf.Clamp(tileH / 160, 2, 5);
            int banner = 7 * scale + 4;
            int sheetW = cols * (tileW + pad) + pad;
            int sheetH = rows * (tileH + banner + pad) + pad;
            var pixels = new Color32[sheetW * sheetH];
            var background = new Color32(24, 24, 28, 255);
            for (int i = 0; i < pixels.Length; i++)
            {
                pixels[i] = background;
            }

            for (int i = 0; i < tiles.Count; i++)
            {
                int col = i % cols;
                int row = i / cols;
                int x0 = pad + col * (tileW + pad);
                // Texture rows go up from the bottom; the first tile sits top left.
                int yTop = sheetH - pad - row * (tileH + banner + pad);
                int y0 = yTop - banner - tiles[i].height;
                Color32[] tile = tiles[i].GetPixels32();
                for (int y = 0; y < tiles[i].height; y++)
                {
                    Array.Copy(tile, y * tiles[i].width, pixels, (y0 + y) * sheetW + x0, tiles[i].width);
                }

                DrawText(pixels, sheetW, x0 + 3, yTop - 2, scale, labels[i].ToUpperInvariant(), new Color32(235, 235, 235, 255));
            }

            var sheet = new Texture2D(sheetW, sheetH, TextureFormat.RGBA32, false);
            sheet.SetPixels32(pixels);
            sheet.Apply();
            return sheet;
        }

        // A 3x5 pixel font: five rows of three bits per glyph, top row first.
        private static readonly Dictionary<char, string> Glyphs = new Dictionary<char, string>
        {
            ['A'] = "010101111101101", ['B'] = "110101110101110", ['C'] = "011100100100011", ['D'] = "110101101101110",
            ['E'] = "111100110100111", ['F'] = "111100110100100", ['G'] = "011100101101011", ['H'] = "101101111101101",
            ['I'] = "111010010010111", ['J'] = "001001001101010", ['K'] = "101101110101101", ['L'] = "100100100100111",
            ['M'] = "101111111101101", ['N'] = "101111111111101", ['O'] = "010101101101010", ['P'] = "110101110100100",
            ['Q'] = "010101101110011", ['R'] = "110101110101101", ['S'] = "011100010001110", ['T'] = "111010010010010",
            ['U'] = "101101101101111", ['V'] = "101101101101010", ['W'] = "101101111111101", ['X'] = "101101010101101",
            ['Y'] = "101101010010010", ['Z'] = "111001010100111", ['0'] = "111101101101111", ['1'] = "010110010010111",
            ['2'] = "110001010100111", ['3'] = "110001010001110", ['4'] = "101101111001001", ['5'] = "111100110001110",
            ['6'] = "011100111101111", ['7'] = "111001010010010", ['8'] = "111101111101111", ['9'] = "111101111001110",
            ['/'] = "001001010100100", ['-'] = "000000111000000", ['.'] = "000000000000010", ['_'] = "000000000000111",
            [':'] = "000010000010000",
        };

        private static void DrawText(Color32[] pixels, int width, int x, int yTop, int scale, string text, Color32 color)
        {
            foreach (char c in text)
            {
                if (Glyphs.TryGetValue(c, out string glyph))
                {
                    for (int row = 0; row < 5; row++)
                    {
                        for (int col = 0; col < 3; col++)
                        {
                            if (glyph[row * 3 + col] != '1')
                            {
                                continue;
                            }

                            for (int dy = 0; dy < scale; dy++)
                            {
                                for (int dx = 0; dx < scale; dx++)
                                {
                                    int px = x + col * scale + dx;
                                    int py = yTop - row * scale - dy;
                                    if (px >= 0 && px < width && py >= 0 && py * width + px < pixels.Length)
                                    {
                                        pixels[py * width + px] = color;
                                    }
                                }
                            }
                        }
                    }
                }

                x += 4 * scale;
            }
        }
    }
}
