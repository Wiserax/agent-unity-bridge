// Agent-Unity Bridge. The toolbox that snippets (aeb run) and the kit commands use.
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using UnityEditor;
using UnityEngine;
using UnityEngine.EventSystems;
using UnityEngine.SceneManagement;
using UnityEngine.UI;

namespace AgentBridge
{
    /// <summary>
    /// What an agent needs to drive a running game without writing a driver script: find, read, tap, wait, capture.
    /// Everything works in Edit mode and in Play mode. Game-specific state is reached with <see cref="Call"/>,
    /// <see cref="Get"/> and <see cref="Set"/>, or with ordinary C# in a snippet.
    /// </summary>
    public static class Kit
    {
        private const BindingFlags Any = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance | BindingFlags.Static | BindingFlags.FlattenHierarchy;
        private static readonly Dictionary<Type, PropertyInfo> TextProperties = new Dictionary<Type, PropertyInfo>();

        internal static object ResultValue;
        internal static bool HasResult;
        internal static readonly List<string> Lines = new List<string>();

        // =============================================================================================================
        // Results
        // =============================================================================================================

        /// <summary>Sets what the command returns (the last call wins). A snippet without yield can simply return a value.</summary>
        public static void Result(object value)
        {
            ResultValue = value;
            HasResult = true;
        }

        /// <summary>Adds a line to the command's log without going through the Unity console.</summary>
        public static void Log(object line)
        {
            Lines.Add(line?.ToString() ?? "null");
        }

        // =============================================================================================================
        // Waiting (yield these from a snippet)
        // =============================================================================================================

        /// <summary>A condition with a timeout. <c>yield return Kit.Until(() => Kit.Active("Result View"), 60);</c></summary>
        public sealed class Wait
        {
            public Func<bool> Condition;
            public double Timeout;
            public string What;
            internal double Started = -1;
        }

        public static Wait Until(Func<bool> condition, double timeoutSeconds = 30, string what = null)
        {
            return new Wait { Condition = condition, Timeout = timeoutSeconds, What = what };
        }

        /// <summary>Waits real seconds (not scaled by Time.timeScale). <c>yield return Kit.Seconds(0.5);</c></summary>
        public static object Seconds(double seconds)
        {
            return seconds;
        }

        /// <summary>
        /// A condition from text, as used by <c>aeb wait</c>: active:NAME, inactive:NAME, text:PART, notext:PART,
        /// scene:NAME, playing, stopped. Several joined with " & " must all hold.
        /// </summary>
        public static Func<bool> Condition(string text)
        {
            var parts = (text ?? "").Split(new[] { " & " }, StringSplitOptions.RemoveEmptyEntries).Select(p => p.Trim()).ToList();
            if (parts.Count == 0)
            {
                throw new ArgumentException("empty condition");
            }

            var checks = new List<Func<bool>>();
            foreach (string part in parts)
            {
                int colon = part.IndexOf(':');
                string kind = (colon < 0 ? part : part.Substring(0, colon)).Trim().ToLowerInvariant();
                string value = colon < 0 ? "" : part.Substring(colon + 1).Trim();
                switch (kind)
                {
                    case "active": checks.Add(() => Active(value)); break;
                    case "inactive": checks.Add(() => !Active(value)); break;
                    case "text": checks.Add(() => HasText(value)); break;
                    case "notext": checks.Add(() => !HasText(value)); break;
                    case "scene": checks.Add(() => Scenes().Any(s => string.Equals(s, value, StringComparison.OrdinalIgnoreCase))); break;
                    case "playing": checks.Add(() => EditorApplication.isPlaying); break;
                    case "stopped": checks.Add(() => !EditorApplication.isPlaying); break;
                    default: throw new ArgumentException($"unknown condition '{part}' (use active:, inactive:, text:, notext:, scene:, playing, stopped)");
                }
            }

            return () => checks.All(c => c());
        }

        // =============================================================================================================
        // Finding and reading
        // =============================================================================================================

        /// <summary>Every transform of the loaded scenes (inactive ones too, DontDestroyOnLoad too), no prefab assets.</summary>
        public static IEnumerable<Transform> All()
        {
            return Resources.FindObjectsOfTypeAll<Transform>()
                .Where(t => t != null && t.gameObject.scene.IsValid() && (t.hideFlags & HideFlags.HideAndDontSave) == 0);
        }

        public static string Path(Transform t)
        {
            var names = new List<string>();
            for (; t != null; t = t.parent)
            {
                names.Add(t.name);
            }

            names.Reverse();
            return string.Join("/", names);
        }

        /// <summary>
        /// A scene object by name or by the end of its hierarchy path ("Shop View/Buy Button"). Active objects win;
        /// an exact name wins over a partial one. Null if nothing matches.
        /// </summary>
        public static GameObject Find(string query)
        {
            return Matches(query).FirstOrDefault();
        }

        public static List<GameObject> Matches(string query)
        {
            if (string.IsNullOrEmpty(query))
            {
                return new List<GameObject>();
            }

            bool isPath = query.Contains("/");
            var scored = new List<(int score, GameObject go)>();
            foreach (Transform t in All())
            {
                int score;
                if (isPath)
                {
                    string path = Path(t);
                    if (path == query) score = 0;
                    else if (path.EndsWith("/" + query, StringComparison.Ordinal)) score = 1;
                    else if (path.EndsWith(query, StringComparison.OrdinalIgnoreCase)) score = 2;
                    else continue;
                }
                else if (t.name == query) score = 0;
                else if (string.Equals(t.name, query, StringComparison.OrdinalIgnoreCase)) score = 1;
                else if (t.name.IndexOf(query, StringComparison.OrdinalIgnoreCase) >= 0) score = 3;
                else continue;

                if (!t.gameObject.activeInHierarchy)
                {
                    score += 10;
                }

                scored.Add((score, t.gameObject));
            }

            return scored.OrderBy(x => x.score).Select(x => x.go).ToList();
        }

        /// <summary>True if an object with this name or path is active in the hierarchy.</summary>
        public static bool Active(string query)
        {
            GameObject go = Find(query);
            return go != null && go.activeInHierarchy;
        }

        /// <summary>The text shown by a component (legacy UI Text, TextMeshPro, anything with a string "text"), or null.</summary>
        public static string TextOf(Component component)
        {
            if (component == null)
            {
                return null;
            }

            Type type = component.GetType();
            if (!TextProperties.TryGetValue(type, out PropertyInfo property))
            {
                property = null;
                if (component is Text || type.Name.IndexOf("Text", StringComparison.Ordinal) >= 0 || type.Name.StartsWith("TMP", StringComparison.Ordinal))
                {
                    PropertyInfo found = type.GetProperty("text", BindingFlags.Public | BindingFlags.Instance);
                    if (found != null && found.PropertyType == typeof(string) && found.CanRead)
                    {
                        property = found;
                    }
                }

                TextProperties[type] = property;
            }

            return property?.GetValue(component) as string;
        }

        /// <summary>The first text on this object or below it.</summary>
        public static string TextOf(GameObject go)
        {
            if (go == null)
            {
                return null;
            }

            foreach (Component c in go.GetComponentsInChildren<Component>(false))
            {
                string text = TextOf(c);
                if (!string.IsNullOrEmpty(text))
                {
                    return text;
                }
            }

            return null;
        }

        /// <summary>Every visible text: (path, text), active objects only.</summary>
        public static List<(string path, string text)> Texts()
        {
            var list = new List<(string, string)>();
            foreach (Transform t in All())
            {
                if (!t.gameObject.activeInHierarchy)
                {
                    continue;
                }

                foreach (Component c in t.GetComponents<Component>())
                {
                    string text = TextOf(c);
                    if (!string.IsNullOrEmpty(text) && (!(c is Behaviour b) || b.enabled))
                    {
                        list.Add((Path(t), text));
                    }
                }
            }

            return list;
        }

        /// <summary>True if any visible text contains this part (case ignored).</summary>
        public static bool HasText(string part)
        {
            return Texts().Any(x => x.text.IndexOf(part, StringComparison.OrdinalIgnoreCase) >= 0);
        }

        public static List<string> Scenes()
        {
            var list = new List<string>();
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                list.Add(SceneManager.GetSceneAt(i).name);
            }

            return list;
        }

        // =============================================================================================================
        // Tapping
        // =============================================================================================================

        /// <summary>Everything a pointer can click right now: (path, text below it, interactable).</summary>
        public static List<(string path, string text, bool interactable)> Clickables()
        {
            var list = new List<(string, string, bool)>();
            var seen = new HashSet<GameObject>();
            foreach (Transform t in All())
            {
                GameObject go = t.gameObject;
                if (!go.activeInHierarchy || !(go.GetComponent<IPointerClickHandler>() is Component) || !seen.Add(go))
                {
                    continue;
                }

                var selectable = go.GetComponent<Selectable>();
                list.Add((Path(t), OneLine(TextOf(go)), selectable == null || selectable.IsInteractable()));
            }

            return list;
        }

        /// <summary>
        /// Clicks a UI element the way a pointer does (down, up, click). The target is an object name, the end of a
        /// path, or the text the player sees on it. Throws with the list of what can be clicked if nothing matches.
        /// </summary>
        public static string Tap(string target)
        {
            GameObject handler = ResolveClickable(target, out string why);
            if (handler == null)
            {
                var options = Clickables().Select(c => c.path.Split('/').Last() + (string.IsNullOrEmpty(c.text) ? "" : $" \"{c.text}\"")).Take(40);
                throw new InvalidOperationException($"nothing to tap for '{target}' ({why}). Clickable now: {string.Join(", ", options)}");
            }

            var selectable = handler.GetComponent<Selectable>();
            if (selectable != null && !selectable.IsInteractable())
            {
                throw new InvalidOperationException($"'{Path(handler.transform)}' is not interactable now");
            }

            var data = new PointerEventData(EventSystem.current)
            {
                button = PointerEventData.InputButton.Left,
                position = ScreenCenter(handler),
                clickCount = 1,
                pointerPress = handler,
            };
            ExecuteEvents.ExecuteHierarchy(handler, data, ExecuteEvents.pointerDownHandler);
            ExecuteEvents.ExecuteHierarchy(handler, data, ExecuteEvents.pointerUpHandler);
            ExecuteEvents.Execute(handler, data, ExecuteEvents.pointerClickHandler);
            return "tapped " + Path(handler.transform);
        }

        private static GameObject ResolveClickable(string target, out string why)
        {
            why = "no object or text matches";
            foreach (GameObject go in Matches(target).Where(g => g.activeInHierarchy))
            {
                GameObject handler = ExecuteEvents.GetEventHandler<IPointerClickHandler>(go);
                if (handler != null)
                {
                    return handler;
                }

                why = "the object exists but neither it nor a parent handles clicks";
            }

            // By the text the player sees: exact first, then partial.
            var texts = Texts();
            foreach (bool exact in new[] { true, false })
            {
                foreach ((string path, string text) in texts)
                {
                    bool match = exact
                        ? string.Equals(text.Trim(), target, StringComparison.OrdinalIgnoreCase)
                        : text.IndexOf(target, StringComparison.OrdinalIgnoreCase) >= 0;
                    if (!match)
                    {
                        continue;
                    }

                    GameObject owner = Matches(path).FirstOrDefault(g => g.activeInHierarchy);
                    GameObject handler = owner == null ? null : ExecuteEvents.GetEventHandler<IPointerClickHandler>(owner);
                    if (handler != null)
                    {
                        return handler;
                    }

                    why = "the text exists but nothing above it handles clicks";
                }
            }

            return null;
        }

        private static Vector2 ScreenCenter(GameObject go)
        {
            if (!(go.transform is RectTransform rect))
            {
                Camera main = Camera.main;
                return main != null ? (Vector2) main.WorldToScreenPoint(go.transform.position) : Vector2.zero;
            }

            var corners = new Vector3[4];
            rect.GetWorldCorners(corners);
            Vector3 center = (corners[0] + corners[2]) * 0.5f;
            Canvas canvas = go.GetComponentInParent<Canvas>();
            Camera camera = canvas != null && canvas.renderMode != RenderMode.ScreenSpaceOverlay ? canvas.worldCamera : null;
            return RectTransformUtility.WorldToScreenPoint(camera, center);
        }

        // =============================================================================================================
        // Dumps
        // =============================================================================================================

        /// <summary>The active hierarchy below an object (or all scene roots): name, components, text. One line per object.</summary>
        public static string Dump(string root = null, int depth = 6, int maxLines = 400)
        {
            var roots = new List<Transform>();
            if (string.IsNullOrEmpty(root))
            {
                roots.AddRange(All().Where(t => t.parent == null && t.gameObject.activeInHierarchy).OrderBy(t => t.gameObject.scene.name).ThenBy(t => t.GetSiblingIndex()));
            }
            else
            {
                GameObject go = Find(root);
                if (go == null)
                {
                    return $"no object '{root}'";
                }

                roots.Add(go.transform);
            }

            var sb = new StringBuilder();
            int lines = 0;
            foreach (Transform t in roots)
            {
                DumpNode(t, 0, depth, maxLines, sb, ref lines);
            }

            if (lines >= maxLines)
            {
                sb.AppendLine($"... cut at {maxLines} lines; dump a smaller root or a lower depth");
            }

            return sb.ToString().TrimEnd();
        }

        private static void DumpNode(Transform t, int level, int depth, int maxLines, StringBuilder sb, ref int lines)
        {
            if (lines >= maxLines || (level > 0 && !t.gameObject.activeSelf))
            {
                return;
            }

            lines++;
            sb.Append(' ', level * 2).Append(t.name);
            if (!t.gameObject.activeInHierarchy)
            {
                sb.Append(" (inactive)");
            }

            var components = t.GetComponents<Component>().Where(c => c != null && !(c is Transform) && !(c is CanvasRenderer)).ToList();
            if (components.Count > 0)
            {
                sb.Append(" [").Append(string.Join(",", components.Select(c => c.GetType().Name))).Append(']');
            }

            foreach (Component c in components)
            {
                string text = TextOf(c);
                if (!string.IsNullOrEmpty(text))
                {
                    sb.Append(" \"").Append(OneLine(text)).Append('"');
                    break;
                }
            }

            sb.AppendLine();
            if (level >= depth)
            {
                if (t.childCount > 0)
                {
                    lines++;
                    sb.Append(' ', (level + 1) * 2).AppendLine($"... {t.childCount} children");
                }

                return;
            }

            foreach (Transform child in t)
            {
                DumpNode(child, level + 1, depth, maxLines, sb, ref lines);
            }
        }

        /// <summary>Where the game is, as text: play state, time, scenes, canvases on screen, what can be clicked.</summary>
        /// <summary>Where the game is, as text. Short by default: the first 20 clickables; <c>all</c> lists every one.</summary>
        public static string State(bool all = false)
        {
            var sb = new StringBuilder();
            sb.AppendLine($"playing: {EditorApplication.isPlaying}, paused: {EditorApplication.isPaused}, timeScale: {Time.timeScale}, frame: {Time.frameCount}, time: {Time.time:0.0}");
            sb.AppendLine("scenes: " + string.Join(", ", Scenes()));
            var canvases = Resources.FindObjectsOfTypeAll<Canvas>()
                .Where(c => c != null && c.gameObject.scene.IsValid() && c.isActiveAndEnabled && c.isRootCanvas)
                .OrderByDescending(c => c.sortingOrder)
                .ToList();
            sb.AppendLine($"canvases ({canvases.Count}, top first):");
            foreach (Canvas canvas in canvases.Take(30))
            {
                var children = new List<string>();
                foreach (Transform child in canvas.transform)
                {
                    if (child.gameObject.activeSelf)
                    {
                        children.Add(child.name);
                    }
                }

                sb.AppendLine($"  {canvas.name} (order {canvas.sortingOrder}): {string.Join(", ", children.Take(12))}{(children.Count > 12 ? ", ..." : "")}");
            }

            var clickables = Clickables();
            sb.AppendLine($"clickable ({clickables.Count}):");
            int shown = all ? clickables.Count : Math.Min(clickables.Count, 20);
            foreach ((string path, string text, bool interactable) in clickables.Take(shown))
            {
                string[] parts = path.Split('/');
                string shortPath = parts.Length <= 2 ? path : parts[parts.Length - 2] + "/" + parts[parts.Length - 1];
                sb.AppendLine($"  {shortPath}{(string.IsNullOrEmpty(text) ? "" : $" \"{text}\"")}{(interactable ? "" : " (disabled)")}");
            }

            if (clickables.Count > shown)
            {
                sb.AppendLine($"  ... {clickables.Count - shown} more: state --all (or tap by the text you expect)");
            }

            return sb.ToString().TrimEnd();
        }

        private static string OneLine(string text)
        {
            if (string.IsNullOrEmpty(text))
            {
                return "";
            }

            string flat = text.Replace("\r", " ").Replace("\n", " ").Trim();
            return flat.Length > 80 ? flat.Substring(0, 80) + "..." : flat;
        }

        // =============================================================================================================
        // Time and capture
        // =============================================================================================================

        public static string TimeScale(float scale)
        {
            Time.timeScale = scale;
            return "Time.timeScale = " + Time.timeScale;
        }

        /// <summary>Saves the Game view to a PNG. <c>yield return Kit.Shot("/abs/path.png");</c></summary>
        public static IEnumerator Shot(string path)
        {
            path = System.IO.Path.GetFullPath(path);
            Directory.CreateDirectory(System.IO.Path.GetDirectoryName(path) ?? ".");
            if (File.Exists(path))
            {
                File.Delete(path);
            }

            ScreenCapture.CaptureScreenshot(path, 1);
            long last = -1;
            double started = EditorApplication.timeSinceStartup;
            while (EditorApplication.timeSinceStartup - started < 8)
            {
                BridgeCommands.RepaintGameView();
                yield return null;
                if (!File.Exists(path))
                {
                    continue;
                }

                long size = new FileInfo(path).Length;
                if (size > 0 && size == last)
                {
                    Log("shot " + path);
                    yield break;
                }

                last = size;
            }

            throw new TimeoutException("the Game view did not produce " + path + " within 8 s");
        }

        /// <summary>
        /// Renders without Play mode and without the Game view. <c>Kit.SceneShot(path)</c>: the main camera;
        /// <c>Kit.SceneShot(path, angles: "front,side,top,iso", target: "Hero", sheet: true)</c>: around an object
        /// (a prefab path renders it alone). Returns the PNG paths; throws if an image is empty.
        /// </summary>
        public static List<string> SceneShot(string path, string angles = null, string target = null, string camera = null,
            bool sceneView = false, int width = 0, int height = 0, bool sheet = false, bool isolate = false, float simulate = 0f)
        {
            var notes = new List<string>();
            List<BridgeShots.Shot> shots = BridgeShots.Capture(new BridgeShots.Options
            {
                Path = path, Angles = angles, Target = target, Camera = camera, SceneView = sceneView,
                Width = width, Height = height, Sheet = sheet, Isolate = isolate, Simulate = simulate,
            }, notes);
            foreach (BridgeShots.Shot shot in shots)
            {
                Log($"shot {shot.Label}: {shot.Path} ({shot.Stats})");
            }

            BridgeShots.Shot empty = shots.FirstOrDefault(x => x.Problem != null);
            if (empty != null)
            {
                throw new InvalidOperationException($"{empty.Path} looks empty: {empty.Problem}");
            }

            return shots.Select(x => x.Path).ToList();
        }

        // =============================================================================================================
        // Console and serialized edits (the same as the console, get and set commands)
        // =============================================================================================================

        /// <summary>The Console window as compact text: <c>Kit.Console("error,warning", 20)</c>; since: a marker, HH:MM or 5m.</summary>
        public static string Console(string types = null, int tail = 30, string since = null, string grep = null, bool full = false)
        {
            return BridgeConsole.Text(types, tail, since, grep, full);
        }

        /// <summary>A serialized field as the Inspector has it: <c>Kit.GetField(rigidbody, "mass")</c>.</summary>
        public static string GetField(UnityEngine.Object target, string field)
        {
            return BridgeEdit.GetField(target, field);
        }

        /// <summary>Sets a serialized field from text, with Undo and the dirty flag: <c>Kit.SetField(light, "m_Color", "#ffcc00")</c>.</summary>
        public static string SetField(UnityEngine.Object target, string field, string value)
        {
            return BridgeEdit.SetField(target, field, value);
        }

        /// <summary>
        /// Opens a prefab asset, lets the code change it, saves it and unloads it, even when the code throws (then
        /// nothing is saved). <c>Kit.EditPrefab("Assets/Prefabs/Hero.prefab", root => root.AddComponent&lt;Rigidbody&gt;());</c>
        /// </summary>
        public static string EditPrefab(string assetPath, Action<GameObject> edit)
        {
            GameObject root = PrefabUtility.LoadPrefabContents(assetPath);
            try
            {
                edit(root);
                PrefabUtility.SaveAsPrefabAsset(root, assetPath, out bool saved);
                if (!saved)
                {
                    throw new InvalidOperationException("Unity could not save " + assetPath);
                }

                return "saved " + assetPath;
            }
            finally
            {
                PrefabUtility.UnloadPrefabContents(root);
            }
        }

        // =============================================================================================================
        // Reflection: reach anything in the game without a driver script
        // =============================================================================================================

        /// <summary>A type by full name or by short name, from any loaded assembly.</summary>
        public static Type TypeOf(string name)
        {
            foreach (Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                Type type = assembly.GetType(name, false);
                if (type != null)
                {
                    return type;
                }
            }

            foreach (Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                Type[] types;
                try
                {
                    types = assembly.GetTypes();
                }
                catch (ReflectionTypeLoadException e)
                {
                    types = e.Types.Where(t => t != null).ToArray();
                }

                Type type = types.FirstOrDefault(t => t.Name == name);
                if (type != null)
                {
                    return type;
                }
            }

            return null;
        }

        /// <summary>The first live object of a type given by name (MonoBehaviour or ScriptableObject), inactive ones too.</summary>
        public static UnityEngine.Object Object(string typeName)
        {
            Type type = TypeOf(typeName) ?? throw new ArgumentException("no type " + typeName);
            return Resources.FindObjectsOfTypeAll(type)
                .OrderByDescending(o => o is Component c ? (c.gameObject.scene.IsValid() ? (c.gameObject.activeInHierarchy ? 2 : 1) : 0) : 1)
                .FirstOrDefault();
        }

        /// <summary>Calls a method of any visibility. Static: <c>Kit.Call("Game.Cheats.AddMoney", 500)</c>. Instance: <c>Kit.Call(obj, "Refresh")</c>.</summary>
        public static object Call(object targetOrStaticName, params object[] args)
        {
            if (targetOrStaticName is string full && full.Contains("."))
            {
                int dot = full.LastIndexOf('.');
                Type type = TypeOf(full.Substring(0, dot)) ?? throw new ArgumentException("no type " + full.Substring(0, dot));
                return Invoke(type, null, full.Substring(dot + 1), args);
            }

            throw new ArgumentException("use Kit.Call(\"Type.Method\", args) or Kit.Call(target, \"Method\", args)");
        }

        public static object Call(object target, string method, params object[] args)
        {
            if (target == null)
            {
                throw new ArgumentNullException(nameof(target));
            }

            return Invoke(target.GetType(), target, method, args);
        }

        private static object Invoke(Type type, object target, string name, object[] args)
        {
            args = args ?? new object[0];
            for (Type t = type; t != null; t = t.BaseType)
            {
                foreach (MethodInfo m in t.GetMethods(Any | BindingFlags.DeclaredOnly).Where(m => m.Name == name && m.GetParameters().Length == args.Length))
                {
                    try
                    {
                        ParameterInfo[] parameters = m.GetParameters();
                        var converted = new object[args.Length];
                        for (int i = 0; i < args.Length; i++)
                        {
                            converted[i] = args[i] == null || parameters[i].ParameterType.IsInstanceOfType(args[i])
                                ? args[i]
                                : Convert.ChangeType(args[i], Nullable.GetUnderlyingType(parameters[i].ParameterType) ?? parameters[i].ParameterType);
                        }

                        return m.Invoke(m.IsStatic ? null : target, converted);
                    }
                    catch (InvalidCastException)
                    {
                    }
                    catch (FormatException)
                    {
                    }
                }
            }

            throw new MissingMethodException($"{type.FullName}.{name} with {args.Length} argument(s)");
        }

        /// <summary>Reads a field or property of any visibility. For a static member pass the Type as target.</summary>
        public static object Get(object target, string member)
        {
            Type type = target as Type ?? target?.GetType() ?? throw new ArgumentNullException(nameof(target));
            object instance = target is Type ? null : target;
            for (Type t = type; t != null; t = t.BaseType)
            {
                FieldInfo field = t.GetField(member, Any | BindingFlags.DeclaredOnly);
                if (field != null)
                {
                    return field.GetValue(instance);
                }

                PropertyInfo property = t.GetProperty(member, Any | BindingFlags.DeclaredOnly);
                if (property != null)
                {
                    return property.GetValue(instance);
                }
            }

            throw new MissingMemberException(type.FullName, member);
        }

        /// <summary>Writes a field or property of any visibility. For a static member pass the Type as target.</summary>
        public static void Set(object target, string member, object value)
        {
            Type type = target as Type ?? target?.GetType() ?? throw new ArgumentNullException(nameof(target));
            object instance = target is Type ? null : target;
            for (Type t = type; t != null; t = t.BaseType)
            {
                FieldInfo field = t.GetField(member, Any | BindingFlags.DeclaredOnly);
                if (field != null)
                {
                    field.SetValue(instance, value == null || field.FieldType.IsInstanceOfType(value) ? value : Convert.ChangeType(value, field.FieldType));
                    return;
                }

                PropertyInfo property = t.GetProperty(member, Any | BindingFlags.DeclaredOnly);
                if (property != null)
                {
                    property.SetValue(instance, value == null || property.PropertyType.IsInstanceOfType(value) ? value : Convert.ChangeType(value, property.PropertyType));
                    return;
                }
            }

            throw new MissingMemberException(type.FullName, member);
        }
    }
}
