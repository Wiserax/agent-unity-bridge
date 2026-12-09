// Agent-Unity Bridge. get, set, add-component, remove-component: serialized edits of scene objects, prefab assets and assets.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Reflection;
using System.Text;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;
using Object = UnityEngine.Object;

namespace AgentBridge
{
    /// <summary>
    /// Reads and writes what the Inspector shows, through SerializedObject, so edits get Undo, prefab overrides and
    /// dirty flags exactly as if a person made them. A target is a scene object (name or path end, as Kit.Find),
    /// a prefab asset (Assets/X.prefab, or Assets/X.prefab:Child/Path for an object inside it), or any other asset
    /// (Assets/Data/Hero.asset). A field is Component.field.sub, with friendly names (mass finds m_Mass, list[2]
    /// finds list.Array.data[2], list.size the length). Prefab and asset edits are saved at once; scene edits are
    /// saved only with --save.
    /// </summary>
    internal static class BridgeEdit
    {
        private sealed class EditError : Exception
        {
            public EditError(string message) : base(message)
            {
            }
        }

        /// <summary>What a target spec points at. Dispose unloads the prefab contents it may have loaded.</summary>
        private sealed class Target : IDisposable
        {
            public GameObject Go;
            public Object Asset;
            public string PrefabPath;
            public GameObject PrefabRoot;
            public string Name;
            public bool ReadOnly;

            public bool InScene => Go != null && PrefabRoot == null && Asset == null;

            public void Dispose()
            {
                if (PrefabRoot != null)
                {
                    PrefabUtility.UnloadPrefabContents(PrefabRoot);
                    PrefabRoot = null;
                }
            }
        }

        public static void Run(RunningState s)
        {
            BridgeRequest r = s.request;
            try
            {
                string message;
                switch (r.command)
                {
                    case "get":
                        message = Get(s);
                        break;
                    case "set":
                        message = Set(s);
                        break;
                    case "add-component":
                        message = AddComponent(s);
                        break;
                    default:
                        message = RemoveComponent(s);
                        break;
                }

                Bridge.Finish("ok", message);
            }
            catch (EditError e)
            {
                Bridge.Finish("failed", e.Message);
            }
            catch (ArgumentException e)
            {
                Bridge.Finish("failed", e.Message);
            }
        }

        // =============================================================================================================
        // Commands
        // =============================================================================================================

        private static string Get(RunningState s)
        {
            BridgeRequest r = s.request;
            int depth = r.depth > 0 ? r.depth : 1;
            using (Target t = Resolve(r.arg, false, s.notes))
            {
                if (string.IsNullOrEmpty(r.field))
                {
                    if (t.Go == null)
                    {
                        s.returnValue = Fields(new SerializedObject(t.Asset), depth);
                        return $"{t.Asset.GetType().Name} {t.Name}";
                    }

                    s.returnValue = Describe(t);
                    return t.Name;
                }

                (Object obj, string path) = Split(t, r.field, s.notes);
                var so = new SerializedObject(obj);
                if (string.IsNullOrEmpty(path))
                {
                    s.returnValue = Fields(so, depth);
                    return $"{obj.GetType().Name} on {t.Name}";
                }

                SerializedProperty p = Find(so, path);
                s.returnValue = $"{p.propertyPath} ({TypeName(p)}) = {Format(p, Math.Max(depth, 2))}" + Parts(p, Math.Max(depth, 2));
                return $"{obj.GetType().Name}.{p.propertyPath} on {t.Name}";
            }
        }

        private static string Set(RunningState s)
        {
            BridgeRequest r = s.request;
            if (string.IsNullOrEmpty(r.field))
            {
                throw new EditError("set needs OBJECT Component.field VALUE (for an asset: ASSET field VALUE)");
            }

            using (Target t = Resolve(r.arg, true, s.notes))
            {
                (Object obj, string path) = Split(t, r.field, s.notes);
                if (string.IsNullOrEmpty(path))
                {
                    throw new EditError($"name the field to set: {obj.GetType().Name}.FIELD (unity-bridge get {Quote(r.arg)} {obj.GetType().Name} lists them)");
                }

                bool wasDirty = t.InScene && t.Go.scene.isDirty;
                var so = new SerializedObject(obj);
                SerializedProperty p = Find(so, path);
                string before = Format(p, 1);
                Undo.IncrementCurrentGroup();
                Undo.SetCurrentGroupName($"AgentBridge set {obj.GetType().Name}.{p.propertyPath}");
                Assign(p, r.value ?? "", t);
                if (t.InScene)
                {
                    so.ApplyModifiedProperties();
                }
                else
                {
                    so.ApplyModifiedPropertiesWithoutUndo();
                }

                so.Update();
                SerializedProperty after = so.FindProperty(p.propertyPath);
                string now = Format(after, 1);
                if (after.propertyType == SerializedPropertyType.ObjectReference && after.objectReferenceValue == null && !IsNull(r.value))
                {
                    throw new EditError($"{p.propertyPath} did not take '{r.value}': the object is not a {RefTypeName(after)}");
                }

                s.returnValue = $"{p.propertyPath}: {before} -> {now}";
                string where = Persist(s, t, obj, wasDirty);
                return $"set {obj.GetType().Name}.{p.propertyPath} on {t.Name}{where}";
            }
        }

        private static string AddComponent(RunningState s)
        {
            BridgeRequest r = s.request;
            using (Target t = Resolve(r.arg, true, s.notes))
            {
                if (t.Go == null)
                {
                    throw new EditError($"{t.Name} is not a GameObject: components live on scene objects and prefabs");
                }

                Type type = ComponentType(r.field);
                bool wasDirty = t.InScene && t.Go.scene.isDirty;
                Component added;
                if (t.InScene)
                {
                    Undo.IncrementCurrentGroup();
                    Undo.SetCurrentGroupName("AgentBridge add " + type.Name);
                    added = Undo.AddComponent(t.Go, type);
                }
                else
                {
                    added = t.Go.AddComponent(type);
                }

                if (added == null)
                {
                    throw new EditError($"Unity did not add {type.Name} to {t.Name} (it may allow only one, or conflict with a component already there; see unity-bridge console)");
                }

                s.returnValue = "components: " + ComponentList(t.Go);
                string where = Persist(s, t, added, wasDirty);
                return $"added {type.Name} to {t.Name}{where}";
            }
        }

        private static string RemoveComponent(RunningState s)
        {
            BridgeRequest r = s.request;
            using (Target t = Resolve(r.arg, true, s.notes))
            {
                if (t.Go == null)
                {
                    throw new EditError($"{t.Name} is not a GameObject");
                }

                Component component = FindComponent(t.Go, r.field, s.notes);
                if (component is Transform)
                {
                    throw new EditError("a Transform cannot be removed (delete the object instead, with unity-bridge run)");
                }

                List<string> needers = t.Go.GetComponents<Component>()
                    .Where(c => c != null && c != component && c.GetType().GetCustomAttributes(typeof(RequireComponent), true).Cast<RequireComponent>()
                        .Any(a => new[] { a.m_Type0, a.m_Type1, a.m_Type2 }.Any(x => x != null && x.IsInstanceOfType(component))))
                    .Select(c => c.GetType().Name).ToList();
                if (needers.Count > 0)
                {
                    throw new EditError($"{component.GetType().Name} is required by {string.Join(", ", needers)} on {t.Name}; remove those first");
                }

                string name = component.GetType().Name;
                bool wasDirty = t.InScene && t.Go.scene.isDirty;
                if (t.InScene)
                {
                    Undo.IncrementCurrentGroup();
                    Undo.SetCurrentGroupName("AgentBridge remove " + name);
                    Undo.DestroyObjectImmediate(component);
                }
                else
                {
                    Object.DestroyImmediate(component, true);
                }

                if (component != null)
                {
                    throw new EditError($"Unity did not remove {name} (see unity-bridge console)");
                }

                s.returnValue = "components: " + ComponentList(t.Go);
                string where = Persist(s, t, t.Go, wasDirty);
                return $"removed {name} from {t.Name}{where}";
            }
        }

        /// <summary>Saves a prefab or an asset at once; a scene only with --save. Returns the words for the message.</summary>
        private static string Persist(RunningState s, Target t, Object changed, bool sceneWasDirty)
        {
            if (t.PrefabRoot != null)
            {
                PrefabUtility.SaveAsPrefabAsset(t.PrefabRoot, t.PrefabPath, out bool saved);
                if (!saved)
                {
                    throw new EditError("Unity could not save the prefab " + t.PrefabPath + " (see unity-bridge console)");
                }

                return ", saved " + t.PrefabPath;
            }

            if (t.Asset != null)
            {
                EditorUtility.SetDirty(t.Asset);
                AssetDatabase.SaveAssetIfDirty(t.Asset);
                return ", saved " + AssetDatabase.GetAssetPath(t.Asset);
            }

            if (EditorApplication.isPlaying)
            {
                s.notes.Add("Play mode: this change lives only until Play ends");
                return " (Play mode, not saved)";
            }

            Scene scene = t.Go.scene;
            if (PrefabUtility.IsPartOfPrefabInstance(t.Go))
            {
                s.notes.Add("the object is a prefab instance: this is an override on the instance, the prefab asset is unchanged (edit Assets/....prefab to change every instance)");
            }

            EditorSceneManager.MarkSceneDirty(scene);
            string scenePath = string.IsNullOrEmpty(scene.path) ? "(untitled)" : scene.path;
            if (!s.request.save)
            {
                s.notes.Add($"the scene {scenePath} has unsaved changes: add --save to save them, or discard with unity-bridge open-scene {scenePath} --force (Undo works too)");
                return ", scene not saved";
            }

            if (string.IsNullOrEmpty(scene.path))
            {
                s.notes.Add("the scene is untitled and was not saved");
                return ", untitled scene not saved";
            }

            if (sceneWasDirty && !s.request.force)
            {
                s.notes.Add($"not saved: {scenePath} had unsaved changes before this edit (maybe a person's work); save them in the editor, or pass --save --force to save everything");
                return ", scene not saved";
            }

            if (!EditorSceneManager.SaveScene(scene))
            {
                throw new EditError("Unity could not save " + scenePath);
            }

            return ", saved " + scenePath;
        }

        // =============================================================================================================
        // Targets
        // =============================================================================================================

        private static Target Resolve(string spec, bool forWriting, List<string> notes)
        {
            if (string.IsNullOrEmpty(spec))
            {
                throw new EditError("name an object: a scene object (name or path end), Assets/X.prefab[:Child/Path] or an asset path");
            }

            if (spec.StartsWith("Assets/", StringComparison.Ordinal) || spec.StartsWith("Packages/", StringComparison.Ordinal))
            {
                return ResolveAsset(spec, forWriting);
            }

            // NAME#N: the Nth of several objects with the same path, in hierarchy order (counted from 0).
            int pick = -1;
            int hash = spec.LastIndexOf('#');
            if (hash > 0 && int.TryParse(spec.Substring(hash + 1), out int n) && n >= 0)
            {
                pick = n;
                spec = spec.Substring(0, hash);
            }

            List<GameObject> matches = Kit.Matches(spec);
            if (pick >= 0)
            {
                List<GameObject> same = matches.Where(g => Score(g, spec) == Score(matches[0], spec)).OrderBy(g => HierarchyKey(g.transform)).ToList();
                if (pick >= same.Count)
                {
                    throw new EditError($"'{spec}' matches {same.Count} object(s); #{pick} does not exist (count from 0)");
                }

                return new Target { Go = same[pick], Name = Kit.Path(same[pick].transform) + "#" + pick };
            }

            if (matches.Count == 0)
            {
                throw new EditError($"no object '{spec}' in the open scenes (a prefab or asset needs its path: Assets/...)");
            }

            List<GameObject> exact = matches.Where(g => Kit.Path(g.transform) == spec).ToList();
            GameObject go = exact.Count > 0 ? exact[0] : matches[0];
            bool ambiguous = exact.Count > 1 || (exact.Count == 0 && matches.Count > 1 && Score(matches[0], spec) == Score(matches[1], spec));
            if (ambiguous)
            {
                string list = string.Join(", ", matches.Take(8).Select(g => Kit.Path(g.transform)));
                string how = exact.Count > 1 ? $"{spec}#0 to #{exact.Count - 1} pick one in hierarchy order" : "give the full path, or NAME#N for the Nth";
                if (forWriting)
                {
                    throw new EditError($"'{spec}' matches {matches.Count} objects ({list}); {how}");
                }

                go = matches.Where(g => Score(g, spec) == Score(matches[0], spec)).OrderBy(g => HierarchyKey(g.transform)).First();
                notes.Add($"'{spec}' matches {matches.Count} objects ({list}); showing the first in hierarchy order ({how})");
            }

            return new Target { Go = go, Name = Kit.Path(go.transform) };
        }

        private static string HierarchyKey(Transform t)
        {
            var parts = new List<string>();
            for (; t != null; t = t.parent)
            {
                parts.Add(t.GetSiblingIndex().ToString("D5"));
            }

            parts.Reverse();
            return string.Join(".", parts);
        }

        private static int Score(GameObject go, string query)
        {
            string path = Kit.Path(go.transform);
            int score;
            if (query.Contains("/"))
            {
                score = path == query ? 0 : path.EndsWith("/" + query, StringComparison.Ordinal) ? 1 : 2;
            }
            else
            {
                score = go.name == query ? 0 : string.Equals(go.name, query, StringComparison.OrdinalIgnoreCase) ? 1 : 3;
            }

            return score + (go.activeInHierarchy ? 0 : 10);
        }

        private static Target ResolveAsset(string spec, bool forWriting)
        {
            string path = spec;
            string inner = "";
            int colon = spec.IndexOf(':');
            if (colon > 0)
            {
                path = spec.Substring(0, colon);
                inner = spec.Substring(colon + 1).Trim('/');
            }

            Object main = AssetDatabase.LoadMainAssetAtPath(path);
            if (main == null)
            {
                throw new EditError($"no asset at '{path}'");
            }

            if (main is GameObject && path.EndsWith(".prefab", StringComparison.OrdinalIgnoreCase))
            {
                var stage = PrefabStageUtility.GetCurrentPrefabStage();
                if (forWriting && stage != null && stage.assetPath == path)
                {
                    throw new EditError($"{path} is open in Prefab Mode in the editor; close it there first (changes made in both places would collide)");
                }

                GameObject root = PrefabUtility.LoadPrefabContents(path);
                var t = new Target { PrefabRoot = root, PrefabPath = path };
                try
                {
                    t.Go = string.IsNullOrEmpty(inner) ? root : FindInside(root, inner);
                    t.Name = path + (string.IsNullOrEmpty(inner) ? "" : ":" + RelativePath(root, t.Go));
                    return t;
                }
                catch
                {
                    t.Dispose();
                    throw;
                }
            }

            if (main is GameObject model)
            {
                // A model (fbx and so on): readable, but its objects come from the importer.
                if (forWriting)
                {
                    throw new EditError($"{spec} is an imported model: change its import settings, or make a prefab from it and edit that");
                }

                return new Target { Go = string.IsNullOrEmpty(inner) ? model : FindInside(model, inner), Name = spec, ReadOnly = true };
            }

            Object asset = main;
            if (!string.IsNullOrEmpty(inner))
            {
                asset = AssetDatabase.LoadAllAssetsAtPath(path).FirstOrDefault(a => a != null && a.name == inner)
                    ?? throw new EditError($"no sub-asset '{inner}' in {path} (has: {string.Join(", ", AssetDatabase.LoadAllAssetsAtPath(path).Where(a => a != null).Select(a => a.name).Distinct().Take(20))})");
            }

            return new Target { Asset = asset, Name = spec };
        }

        private static GameObject FindInside(GameObject root, string inner)
        {
            if (inner == root.name)
            {
                return root;
            }

            string relative = inner.StartsWith(root.name + "/", StringComparison.Ordinal) ? inner.Substring(root.name.Length + 1) : inner;
            Transform found = root.transform.Find(relative);
            if (found != null)
            {
                return found.gameObject;
            }

            List<Transform> byName = root.GetComponentsInChildren<Transform>(true)
                .Where(x => x.name == inner || RelativePath(root, x.gameObject).EndsWith("/" + inner, StringComparison.Ordinal)).ToList();
            if (byName.Count == 1)
            {
                return byName[0].gameObject;
            }

            if (byName.Count > 1)
            {
                throw new EditError($"'{inner}' matches {byName.Count} objects in the prefab ({string.Join(", ", byName.Take(8).Select(x => RelativePath(root, x.gameObject)))}); give the path from the root");
            }

            throw new EditError($"no object '{inner}' in the prefab; its children: {string.Join(", ", root.transform.Cast<Transform>().Select(c => c.name).Take(20))}");
        }

        private static string RelativePath(GameObject root, GameObject go)
        {
            var names = new List<string>();
            for (Transform t = go.transform; t != null && t != root.transform; t = t.parent)
            {
                names.Add(t.name);
            }

            names.Reverse();
            return names.Count == 0 ? root.name : string.Join("/", names);
        }

        /// <summary>The component (or asset) a field spec starts with, and the property path after it.</summary>
        private static (Object, string) Split(Target t, string spec, List<string> notes)
        {
            if (t.Go == null)
            {
                // An asset: the spec is the property path; a leading type name is allowed and dropped.
                string typeName = t.Asset.GetType().Name;
                if (spec.Equals(typeName, StringComparison.OrdinalIgnoreCase))
                {
                    return (t.Asset, "");
                }

                if (spec.StartsWith(typeName + ".", StringComparison.OrdinalIgnoreCase))
                {
                    spec = spec.Substring(typeName.Length + 1);
                }

                return (t.Asset, spec);
            }

            int dot = spec.IndexOf('.');
            string component = dot < 0 ? spec : spec.Substring(0, dot);
            string path = dot < 0 ? "" : spec.Substring(dot + 1);
            if (component.Equals("GameObject", StringComparison.OrdinalIgnoreCase))
            {
                return (t.Go, path);
            }

            return (FindComponent(t.Go, component, notes), path);
        }

        private static Component FindComponent(GameObject go, string spec, List<string> notes)
        {
            if (string.IsNullOrEmpty(spec))
            {
                throw new EditError("name a component type, for example Rigidbody");
            }

            int index = -1;
            int hash = spec.IndexOf('#');
            if (hash > 0 && int.TryParse(spec.Substring(hash + 1), out int parsed))
            {
                index = parsed;
                spec = spec.Substring(0, hash);
            }

            Component[] all = go.GetComponents<Component>();
            List<Component> matches = all.Where(c => c != null && (c.GetType().Name.Equals(spec, StringComparison.OrdinalIgnoreCase) ||
                string.Equals(c.GetType().FullName, spec, StringComparison.OrdinalIgnoreCase))).ToList();
            if (matches.Count == 0)
            {
                // A base type: Collider finds a BoxCollider, Renderer a MeshRenderer.
                matches = all.Where(c => c != null && BaseNames(c.GetType()).Contains(spec, StringComparer.OrdinalIgnoreCase)).ToList();
            }

            if (matches.Count == 0)
            {
                throw new EditError($"no {spec} on {go.name}; it has: {ComponentList(go)}" + (all.Any(c => c == null) ? " (and a missing script)" : ""));
            }

            if (index >= matches.Count)
            {
                throw new EditError($"{go.name} has {matches.Count} {spec} component(s); #{index} does not exist (count from 0)");
            }

            if (index < 0 && matches.Count > 1)
            {
                notes.Add($"{go.name} has {matches.Count} {matches[0].GetType().Name} components; using #0 ({spec}#1 for the next)");
            }

            return matches[Math.Max(0, index)];
        }

        private static IEnumerable<string> BaseNames(Type type)
        {
            for (Type t = type.BaseType; t != null && t != typeof(Component); t = t.BaseType)
            {
                yield return t.Name;
            }
        }

        private static string ComponentList(GameObject go)
        {
            return string.Join(", ", go.GetComponents<Component>().Select(c => c == null ? "(missing script)" : c.GetType().Name));
        }

        private static Type ComponentType(string name)
        {
            if (string.IsNullOrEmpty(name))
            {
                throw new EditError("name the component type to add, for example Rigidbody or Game.HeroView");
            }

            var found = new List<Type>();
            foreach (Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                Type[] types;
                try
                {
                    types = assembly.GetTypes();
                }
                catch (ReflectionTypeLoadException e)
                {
                    types = e.Types.Where(x => x != null).ToArray();
                }

                found.AddRange(types.Where(x => typeof(Component).IsAssignableFrom(x) && !x.IsAbstract && !x.IsGenericTypeDefinition &&
                    (x.FullName == name || x.Name == name)));
            }

            if (found.Count == 0)
            {
                throw new EditError($"no component type '{name}' in the loaded assemblies (did the last refresh compile?)");
            }

            if (found.Count > 1)
            {
                Type exact = found.FirstOrDefault(x => x.FullName == name) ?? found.FirstOrDefault(x => x.Namespace == "UnityEngine");
                if (exact == null)
                {
                    throw new EditError($"'{name}' is ambiguous: {string.Join(", ", found.Select(x => x.FullName).Take(8))}; give the full name");
                }

                return exact;
            }

            return found[0];
        }

        private static string Describe(Target t)
        {
            GameObject go = t.Go;
            var sb = new StringBuilder();
            string where = t.PrefabPath != null ? "prefab " + t.PrefabPath : go.scene.IsValid() ? "scene " + (string.IsNullOrEmpty(go.scene.path) ? go.scene.name : go.scene.path) : "asset";
            string prefab = t.InScene && PrefabUtility.IsPartOfPrefabInstance(go) ? ", instance of " + PrefabUtility.GetPrefabAssetPathOfNearestInstanceRoot(go) : "";
            sb.AppendLine($"{t.Name} ({where}{prefab}, {(go.activeInHierarchy ? "active" : go.activeSelf ? "inactive parent" : "inactive")}, layer {LayerMask.LayerToName(go.layer)}, tag {go.tag})");
            sb.AppendLine("components: " + ComponentList(go));
            var children = go.transform.Cast<Transform>().Select(c => c.name).ToList();
            if (children.Count > 0)
            {
                sb.AppendLine($"children ({children.Count}): {string.Join(", ", children.Take(20))}{(children.Count > 20 ? ", ..." : "")}");
            }

            sb.Append("fields: unity-bridge get ").Append(Quote(t.Name)).Append(" COMPONENT");
            return sb.ToString();
        }

        // =============================================================================================================
        // Properties
        // =============================================================================================================

        private static SerializedProperty Find(SerializedObject so, string path)
        {
            SerializedProperty direct = so.FindProperty(path);
            if (direct != null)
            {
                return direct;
            }

            SerializedProperty current = null;
            foreach (string raw in path.Split('.'))
            {
                string segment = raw;
                int? index = null;
                int bracket = segment.IndexOf('[');
                if (bracket > 0 && segment.EndsWith("]", StringComparison.Ordinal) && int.TryParse(segment.Substring(bracket + 1, segment.Length - bracket - 2), out int i))
                {
                    index = i;
                    segment = segment.Substring(0, bracket);
                }

                SerializedProperty next;
                string low = segment.ToLowerInvariant();
                if (current != null && current.isArray && current.propertyType != SerializedPropertyType.String && (low == "size" || low == "length" || low == "count"))
                {
                    next = current.FindPropertyRelative("Array.size");
                }
                else if (current != null && current.isArray && segment == "Array")
                {
                    continue;
                }
                else
                {
                    next = Child(so, current, segment);
                }

                if (next == null)
                {
                    string options = string.Join(", ", Children(so, current).Select(c => c.name).Take(30));
                    throw new EditError($"no field '{segment}' in {(current == null ? so.targetObject.GetType().Name : current.propertyPath)}; fields: {options}");
                }

                if (index.HasValue)
                {
                    if (!next.isArray)
                    {
                        throw new EditError($"{next.propertyPath} is not a list");
                    }

                    if (index.Value >= next.arraySize)
                    {
                        throw new EditError($"{next.propertyPath} has {next.arraySize} item(s); [{index.Value}] does not exist (grow it with {next.propertyPath}.size)");
                    }

                    next = next.GetArrayElementAtIndex(index.Value);
                }

                current = next;
            }

            return current ?? throw new EditError("empty field path");
        }

        private static SerializedProperty Child(SerializedObject so, SerializedProperty parent, string name)
        {
            string capital = name.Length > 0 ? char.ToUpperInvariant(name[0]) + name.Substring(1) : name;
            // Transform keeps local values: position finds m_LocalPosition, rotation and eulerAngles m_LocalRotation.
            string local = name.StartsWith("local", StringComparison.OrdinalIgnoreCase) ? capital.Substring(5) : capital;
            if (local.Equals("EulerAngles", StringComparison.OrdinalIgnoreCase))
            {
                local = "Rotation";
            }

            foreach (string candidate in new[] { name, "m_" + capital, "m_" + name, "m_Local" + local })
            {
                SerializedProperty p = parent == null ? so.FindProperty(candidate) : parent.FindPropertyRelative(candidate);
                if (p != null)
                {
                    return p;
                }
            }

            string flat = name.Replace(" ", "").Replace("_", "");
            return Children(so, parent).FirstOrDefault(c =>
                c.name.Equals(name, StringComparison.OrdinalIgnoreCase) ||
                c.name.Replace("_", "").Equals("m" + flat, StringComparison.OrdinalIgnoreCase) ||
                c.displayName.Replace(" ", "").Equals(flat, StringComparison.OrdinalIgnoreCase));
        }

        private static IEnumerable<SerializedProperty> Children(SerializedObject so, SerializedProperty parent)
        {
            SerializedProperty it = parent == null ? so.GetIterator() : parent.Copy();
            SerializedProperty end = parent?.GetEndProperty();
            bool enter = true;
            while (it.NextVisible(enter))
            {
                enter = false;
                if (end != null && SerializedProperty.EqualContents(it, end))
                {
                    yield break;
                }

                yield return it.Copy();
            }
        }

        private static string Fields(SerializedObject so, int depth)
        {
            var sb = new StringBuilder();
            foreach (SerializedProperty p in Children(so, null))
            {
                if (p.name == "m_Script")
                {
                    continue;
                }

                sb.Append(p.propertyPath).Append(" (").Append(TypeName(p)).Append(") = ").Append(Format(p, depth)).Append('\n');
            }

            return sb.ToString().TrimEnd();
        }

        /// <summary>For get of one struct or list field: its parts, one per line.</summary>
        private static string Parts(SerializedProperty p, int depth)
        {
            if (p.propertyType != SerializedPropertyType.Generic && p.propertyType != SerializedPropertyType.ManagedReference)
            {
                return "";
            }

            var sb = new StringBuilder();
            int shown = 0;
            foreach (SerializedProperty child in Children(p.serializedObject, p))
            {
                if (child.depth != p.depth + 1 && !(p.isArray && child.depth == p.depth + 2))
                {
                    continue;
                }

                if (child.propertyType == SerializedPropertyType.ArraySize || child.name == "Array")
                {
                    continue;
                }

                if (++shown > 50)
                {
                    sb.Append("\n  ...");
                    break;
                }

                sb.Append("\n  ").Append(child.propertyPath).Append(" (").Append(TypeName(child)).Append(") = ").Append(Format(child, depth - 1));
            }

            return sb.ToString();
        }

        private static string TypeName(SerializedProperty p)
        {
            switch (p.propertyType)
            {
                case SerializedPropertyType.ObjectReference:
                    return RefTypeName(p);
                case SerializedPropertyType.Enum:
                    return "enum " + string.Join("|", p.enumNames.Take(12)) + (p.enumNames.Length > 12 ? "|..." : "");
                case SerializedPropertyType.Generic:
                    return p.isArray ? $"list of {p.arrayElementType}" : p.type;
                default:
                    return p.type;
            }
        }

        private static string RefTypeName(SerializedProperty p)
        {
            string type = p.type;
            if (type.StartsWith("PPtr<", StringComparison.Ordinal))
            {
                type = type.Substring(5).TrimEnd('>').TrimStart('$');
            }

            return type;
        }

        public static string Format(SerializedProperty p, int depth)
        {
            CultureInfo c = CultureInfo.InvariantCulture;
            switch (p.propertyType)
            {
                case SerializedPropertyType.Integer:
                    return p.type == "ulong" ? p.ulongValue.ToString(c) : p.longValue.ToString(c);
                case SerializedPropertyType.Boolean:
                    return p.boolValue ? "true" : "false";
                case SerializedPropertyType.Float:
                    return p.type == "double" ? p.doubleValue.ToString("R", c) : p.floatValue.ToString("R", c);
                case SerializedPropertyType.String:
                    string text = p.stringValue ?? "";
                    return "\"" + (text.Length > 200 ? text.Substring(0, 200) + "..." : text).Replace("\n", "\\n") + "\"";
                case SerializedPropertyType.Color:
                    Color col = p.colorValue;
                    return $"#{ColorUtility.ToHtmlStringRGBA(col)} ({col.r.ToString("0.###", c)}, {col.g.ToString("0.###", c)}, {col.b.ToString("0.###", c)}, {col.a.ToString("0.###", c)})";
                case SerializedPropertyType.ObjectReference:
                    return Ref(p.objectReferenceValue);
                case SerializedPropertyType.LayerMask:
                    int mask = p.intValue;
                    var names = Enumerable.Range(0, 32).Where(i => (mask & (1 << i)) != 0).Select(LayerMask.LayerToName).Where(n => !string.IsNullOrEmpty(n)).ToList();
                    return mask == -1 ? "Everything" : mask == 0 ? "Nothing" : string.Join(",", names);
                case SerializedPropertyType.Enum:
                    return p.enumValueIndex >= 0 && p.enumValueIndex < p.enumNames.Length ? p.enumNames[p.enumValueIndex] : p.intValue.ToString(c);
                case SerializedPropertyType.Vector2:
                    return V(c, p.vector2Value.x, p.vector2Value.y);
                case SerializedPropertyType.Vector3:
                    return V(c, p.vector3Value.x, p.vector3Value.y, p.vector3Value.z);
                case SerializedPropertyType.Vector4:
                    return V(c, p.vector4Value.x, p.vector4Value.y, p.vector4Value.z, p.vector4Value.w);
                case SerializedPropertyType.Vector2Int:
                    return V(c, p.vector2IntValue.x, p.vector2IntValue.y);
                case SerializedPropertyType.Vector3Int:
                    return V(c, p.vector3IntValue.x, p.vector3IntValue.y, p.vector3IntValue.z);
                case SerializedPropertyType.Quaternion:
                    Vector3 e = p.quaternionValue.eulerAngles;
                    return "euler " + V(c, e.x, e.y, e.z);
                case SerializedPropertyType.Rect:
                    return V(c, p.rectValue.x, p.rectValue.y, p.rectValue.width, p.rectValue.height);
                case SerializedPropertyType.RectInt:
                    return V(c, p.rectIntValue.x, p.rectIntValue.y, p.rectIntValue.width, p.rectIntValue.height);
                case SerializedPropertyType.Bounds:
                    return "center " + V(c, p.boundsValue.center.x, p.boundsValue.center.y, p.boundsValue.center.z) + " size " + V(c, p.boundsValue.size.x, p.boundsValue.size.y, p.boundsValue.size.z);
                case SerializedPropertyType.ArraySize:
                    return p.intValue.ToString(c);
                case SerializedPropertyType.Character:
                    return "'" + (char) p.intValue + "'";
                case SerializedPropertyType.AnimationCurve:
                    return $"curve, {p.animationCurveValue?.length ?? 0} keys";
                case SerializedPropertyType.Gradient:
                    return "gradient";
                case SerializedPropertyType.Hash128:
                    return p.hash128Value.ToString();
                case SerializedPropertyType.ManagedReference:
                    return string.IsNullOrEmpty(p.managedReferenceFullTypename) ? "null" : p.managedReferenceFullTypename.Split(' ').Last() + (depth > 0 ? " " + Inline(p, depth) : "");
                case SerializedPropertyType.Generic:
                    if (p.isArray)
                    {
                        if (depth <= 0 || p.arraySize == 0)
                        {
                            return $"[{p.arraySize} item(s)]";
                        }

                        var items = new List<string>();
                        for (int i = 0; i < Math.Min(p.arraySize, 5); i++)
                        {
                            items.Add(Format(p.GetArrayElementAtIndex(i), depth - 1));
                        }

                        return $"[{p.arraySize}] " + string.Join(", ", items) + (p.arraySize > 5 ? ", ..." : "");
                    }

                    return depth > 0 ? Inline(p, depth) : "{...}";
                default:
                    return "(" + p.propertyType + ")";
            }
        }

        private static string Inline(SerializedProperty p, int depth)
        {
            var parts = new List<string>();
            foreach (SerializedProperty child in Children(p.serializedObject, p))
            {
                if (child.depth != p.depth + 1)
                {
                    continue;
                }

                parts.Add(child.name + ": " + Format(child, depth - 1));
                if (parts.Count >= 8)
                {
                    parts.Add("...");
                    break;
                }
            }

            string text = "{" + string.Join(", ", parts) + "}";
            return text.Length > 300 ? text.Substring(0, 300) + "...}" : text;
        }

        private static string V(CultureInfo c, params float[] values)
        {
            return "(" + string.Join(", ", values.Select(v => v.ToString("0.####", c))) + ")";
        }

        private static string Ref(Object o)
        {
            if (o == null)
            {
                return "None";
            }

            string path = AssetDatabase.GetAssetPath(o);
            if (!string.IsNullOrEmpty(path))
            {
                return $"{o.name} ({o.GetType().Name}, {path})";
            }

            Transform t = o is Component comp ? comp.transform : o is GameObject go ? go.transform : null;
            return t != null ? $"{Kit.Path(t)} ({o.GetType().Name})" : $"{o.name} ({o.GetType().Name})";
        }

        // =============================================================================================================
        // Assigning a value given as text
        // =============================================================================================================

        private static bool IsNull(string value)
        {
            return string.IsNullOrEmpty(value) || value.Equals("null", StringComparison.OrdinalIgnoreCase) || value.Equals("none", StringComparison.OrdinalIgnoreCase);
        }

        private static float[] Numbers(string value, int min, int max, string what)
        {
            string[] parts = value.Trim().Trim('(', ')', '[', ']').Split(new[] { ',', ' ', ';' }, StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length < min || parts.Length > max)
            {
                throw new EditError($"{what} needs {(min == max ? min.ToString() : min + " to " + max)} numbers like 1,2,3 (got '{value}')");
            }

            return parts.Select(x => float.TryParse(x, NumberStyles.Float, CultureInfo.InvariantCulture, out float f) ? f : throw new EditError($"'{x}' is not a number")).ToArray();
        }

        private static void Assign(SerializedProperty p, string value, Target t)
        {
            CultureInfo c = CultureInfo.InvariantCulture;
            string v = value.Trim();
            switch (p.propertyType)
            {
                case SerializedPropertyType.Integer:
                case SerializedPropertyType.ArraySize:
                    if (!long.TryParse(v, NumberStyles.Integer, c, out long l))
                    {
                        if (!double.TryParse(v, NumberStyles.Float, c, out double d) || d != Math.Floor(d))
                        {
                            throw new EditError($"{p.propertyPath} is an integer; '{value}' is not");
                        }

                        l = (long) d;
                    }

                    if (p.propertyType == SerializedPropertyType.ArraySize || p.name == "size")
                    {
                        p.intValue = (int) l;
                    }
                    else
                    {
                        p.longValue = l;
                    }

                    return;
                case SerializedPropertyType.Boolean:
                    switch (v.ToLowerInvariant())
                    {
                        case "true": case "1": case "yes": case "on": p.boolValue = true; return;
                        case "false": case "0": case "no": case "off": p.boolValue = false; return;
                        default: throw new EditError($"{p.propertyPath} is true or false; '{value}' is neither");
                    }

                case SerializedPropertyType.Float:
                    if (!double.TryParse(v, NumberStyles.Float, c, out double number))
                    {
                        throw new EditError($"{p.propertyPath} is a number; '{value}' is not");
                    }

                    if (p.type == "double")
                    {
                        p.doubleValue = number;
                    }
                    else
                    {
                        p.floatValue = (float) number;
                    }

                    return;
                case SerializedPropertyType.String:
                    p.stringValue = value;
                    return;
                case SerializedPropertyType.Character:
                    p.intValue = value.Length > 0 ? value[0] : 0;
                    return;
                case SerializedPropertyType.Color:
                    if (ColorUtility.TryParseHtmlString(v, out Color html))
                    {
                        p.colorValue = html;
                        return;
                    }

                    float[] rgba = Numbers(v, 3, 4, p.propertyPath);
                    bool bytes = rgba.Any(x => x > 1f);
                    float Scale(float x) => bytes ? x / 255f : x;
                    p.colorValue = new Color(Scale(rgba[0]), Scale(rgba[1]), Scale(rgba[2]), rgba.Length > 3 ? Scale(rgba[3]) : 1f);
                    return;
                case SerializedPropertyType.Vector2:
                    float[] v2 = Numbers(v, 2, 2, p.propertyPath);
                    p.vector2Value = new Vector2(v2[0], v2[1]);
                    return;
                case SerializedPropertyType.Vector3:
                    float[] v3 = Numbers(v, 3, 3, p.propertyPath);
                    p.vector3Value = new Vector3(v3[0], v3[1], v3[2]);
                    return;
                case SerializedPropertyType.Vector4:
                    float[] v4 = Numbers(v, 4, 4, p.propertyPath);
                    p.vector4Value = new Vector4(v4[0], v4[1], v4[2], v4[3]);
                    return;
                case SerializedPropertyType.Vector2Int:
                    float[] i2 = Numbers(v, 2, 2, p.propertyPath);
                    p.vector2IntValue = new Vector2Int((int) i2[0], (int) i2[1]);
                    return;
                case SerializedPropertyType.Vector3Int:
                    float[] i3 = Numbers(v, 3, 3, p.propertyPath);
                    p.vector3IntValue = new Vector3Int((int) i3[0], (int) i3[1], (int) i3[2]);
                    return;
                case SerializedPropertyType.Quaternion:
                    float[] q = Numbers(v, 3, 4, p.propertyPath + " (3 numbers are euler degrees, 4 a quaternion)");
                    p.quaternionValue = q.Length == 3 ? Quaternion.Euler(q[0], q[1], q[2]) : new Quaternion(q[0], q[1], q[2], q[3]);
                    return;
                case SerializedPropertyType.Rect:
                    float[] rect = Numbers(v, 4, 4, p.propertyPath + " (x,y,width,height)");
                    p.rectValue = new Rect(rect[0], rect[1], rect[2], rect[3]);
                    return;
                case SerializedPropertyType.RectInt:
                    float[] ri = Numbers(v, 4, 4, p.propertyPath + " (x,y,width,height)");
                    p.rectIntValue = new RectInt((int) ri[0], (int) ri[1], (int) ri[2], (int) ri[3]);
                    return;
                case SerializedPropertyType.Bounds:
                    float[] b = Numbers(v, 6, 6, p.propertyPath + " (center x,y,z then size x,y,z)");
                    p.boundsValue = new Bounds(new Vector3(b[0], b[1], b[2]), new Vector3(b[3], b[4], b[5]));
                    return;
                case SerializedPropertyType.LayerMask:
                    if (int.TryParse(v, NumberStyles.Integer, c, out int maskValue))
                    {
                        p.intValue = maskValue;
                        return;
                    }

                    string[] layers = v.Split(new[] { ',', '|' }, StringSplitOptions.RemoveEmptyEntries).Select(x => x.Trim()).ToArray();
                    string unknown = layers.FirstOrDefault(x => LayerMask.NameToLayer(x) < 0 && x != "Everything" && x != "Nothing");
                    if (unknown != null)
                    {
                        throw new EditError($"no layer '{unknown}'");
                    }

                    p.intValue = layers.Contains("Everything") ? -1 : layers.Contains("Nothing") ? 0 : LayerMask.GetMask(layers);
                    return;
                case SerializedPropertyType.Enum:
                    int found = Array.FindIndex(p.enumNames, n => n.Equals(v, StringComparison.OrdinalIgnoreCase));
                    if (found < 0)
                    {
                        found = Array.FindIndex(p.enumDisplayNames, n => n.Replace(" ", "").Equals(v.Replace(" ", ""), StringComparison.OrdinalIgnoreCase));
                    }

                    if (found >= 0)
                    {
                        p.enumValueIndex = found;
                        return;
                    }

                    if (int.TryParse(v, NumberStyles.Integer, c, out int raw))
                    {
                        p.intValue = raw;
                        return;
                    }

                    throw new EditError($"{p.propertyPath} is one of {string.Join(", ", p.enumNames)} (or its number); not '{value}'");
                case SerializedPropertyType.ObjectReference:
                    p.objectReferenceValue = IsNull(v) ? null : Reference(v, RefTypeName(p), t);
                    return;
                case SerializedPropertyType.Generic:
                    throw new EditError(p.isArray
                        ? $"{p.propertyPath} is a list: set its length with {p.propertyPath}.size and items with {p.propertyPath}[i]"
                        : $"{p.propertyPath} is a {p.type}: set its fields one by one ({string.Join(", ", Children(p.serializedObject, p).Where(x => x.depth == p.depth + 1).Select(x => p.propertyPath + "." + x.name).Take(6))})");
                default:
                    throw new EditError($"{p.propertyPath} is a {p.propertyType}; set it with unity-bridge run (SerializedObject or the component's own API)");
            }
        }

        /// <summary>An object for a reference field: an asset path (optionally :SubAsset) or an object in the same scene or prefab.</summary>
        private static Object Reference(string value, string typeName, Target t)
        {
            Type wanted = Kit.TypeOf(typeName) ?? typeof(Object);
            if (value.StartsWith("Assets/", StringComparison.Ordinal) || value.StartsWith("Packages/", StringComparison.Ordinal))
            {
                string path = value;
                string sub = null;
                int colon = value.IndexOf(':');
                if (colon > 0)
                {
                    path = value.Substring(0, colon);
                    sub = value.Substring(colon + 1);
                }

                Object[] all = AssetDatabase.LoadAllAssetsAtPath(path).Where(a => a != null).ToArray();
                if (all.Length == 0)
                {
                    throw new EditError($"no asset at '{path}'");
                }

                Object main = AssetDatabase.LoadMainAssetAtPath(path);
                IEnumerable<Object> candidates = new[] { main }.Concat(all).Where(a => sub == null || a.name == sub);
                foreach (Object candidate in candidates)
                {
                    if (wanted.IsInstanceOfType(candidate))
                    {
                        return candidate;
                    }

                    if (candidate is GameObject go && typeof(Component).IsAssignableFrom(wanted) && go.GetComponent(wanted) != null)
                    {
                        return go.GetComponent(wanted);
                    }
                }

                throw new EditError($"{path}{(sub != null ? ":" + sub : "")} has no {typeName} (has: {string.Join(", ", all.Select(a => a.name + " " + a.GetType().Name).Distinct().Take(10))})");
            }

            GameObject target = t.PrefabRoot != null ? FindInside(t.PrefabRoot, value) : Kit.Find(value);
            if (target == null)
            {
                throw new EditError($"no object '{value}' for {typeName} (an asset needs its path: Assets/...)");
            }

            if (wanted.IsInstanceOfType(target))
            {
                return target;
            }

            if (typeof(Component).IsAssignableFrom(wanted))
            {
                Component component = target.GetComponent(wanted);
                if (component != null)
                {
                    return component;
                }
            }

            throw new EditError($"{Kit.Path(target.transform)} has no {typeName}");
        }

        private static string Quote(string text)
        {
            return text.Contains(" ") ? "\"" + text + "\"" : text;
        }

        /// <summary>A scene object as get resolves it (name, path end, NAME#N); the first of several equal ones.</summary>
        public static GameObject SceneObject(string spec, List<string> notes)
        {
            try
            {
                return Resolve(spec, false, notes).Go;
            }
            catch (EditError e)
            {
                throw new ArgumentException(e.Message);
            }
        }

        // =============================================================================================================
        // For snippets (Kit)
        // =============================================================================================================

        /// <summary>Kit.GetField: the formatted value of a serialized field of any object.</summary>
        public static string GetField(Object obj, string path)
        {
            try
            {
                SerializedProperty p = Find(new SerializedObject(obj), path);
                return Format(p, 2);
            }
            catch (EditError e)
            {
                throw new ArgumentException(e.Message);
            }
        }

        /// <summary>Kit.SetField: sets a serialized field from text, with Undo and the dirty flag; returns "old -> new".</summary>
        public static string SetField(Object obj, string path, string value)
        {
            try
            {
                var so = new SerializedObject(obj);
                SerializedProperty p = Find(so, path);
                string before = Format(p, 1);
                Assign(p, value, new Target { Go = obj as GameObject ?? (obj as Component)?.gameObject });
                so.ApplyModifiedProperties();
                so.Update();
                if (obj is Component component && !EditorApplication.isPlaying && component.gameObject.scene.IsValid())
                {
                    EditorSceneManager.MarkSceneDirty(component.gameObject.scene);
                }
                else if (EditorUtility.IsPersistent(obj))
                {
                    EditorUtility.SetDirty(obj);
                }

                return before + " -> " + Format(so.FindProperty(p.propertyPath), 1);
            }
            catch (EditError e)
            {
                throw new ArgumentException(e.Message);
            }
        }
    }
}
