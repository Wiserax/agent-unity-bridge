// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEditor.TestTools.TestRunner.Api;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace AgentBridge
{
    /// <summary>
    /// The command handlers. Each one starts in <see cref="Start"/> and is advanced by <see cref="Tick"/> on every
    /// editor update until it calls <see cref="Bridge.Finish"/>. Their progress lives in <see cref="RunningState"/>.
    /// </summary>
    internal static class BridgeCommands
    {
        public static void Start(RunningState s)
        {
            switch (s.request.command)
            {
                case "refresh":
                    StartRefresh(s);
                    break;
                case "run-tests":
                    BridgeTests.Start(s);
                    break;
                case "execute":
                    StartExecute(s);
                    break;
                case "run":
                case "kit":
                    BridgeRun.Start(s);
                    break;
                case "quit":
                    Quit(s);
                    break;
                case "play":
                    StartPlay(s);
                    break;
                case "stop":
                    StartStop(s);
                    break;
                case "screenshot":
                    StartScreenshot(s);
                    break;
                case "game-view-size":
                    GameViewSize(s);
                    break;
                case "open-scene":
                    OpenScene(s);
                    break;
                case "get":
                case "set":
                case "add-component":
                case "remove-component":
                    BridgeEdit.Run(s);
                    break;
                default:
                    Bridge.Finish("error", $"unknown command '{s.request.command}'");
                    break;
            }
        }

        public static void Tick(RunningState s)
        {
            switch (s.request.command)
            {
                case "refresh":
                    TickRefresh(s);
                    break;
                case "run-tests":
                    BridgeTests.Tick(s);
                    break;
                case "execute":
                    TickExecute(s);
                    break;
                case "run":
                case "kit":
                    BridgeRun.Tick(s);
                    break;
                case "play":
                    TickPlay(s);
                    break;
                case "stop":
                    TickStop(s);
                    break;
                case "screenshot":
                    TickScreenshot(s);
                    break;
            }
        }

        /// <summary>Adds command-specific data to a result (compiler messages after a refresh or an execute).</summary>
        public static void FillResult(RunningState s, BridgeResult result)
        {
            string command = s.request.command;
            if (command == "screenshot" || command == "game-view-size")
            {
                result.path = s.request.path;
                result.width = s.request.width;
                result.height = s.request.height;
            }

            if (command != "refresh" && command != "execute" && command != "run")
            {
                return;
            }

            CompileStore store = Bridge.LoadCompileStore();
            result.compiled = store.starts > s.compileStartsAtStart;
            DateTime started = Bridge.ParseUtc(s.startedUtc) ?? DateTime.UtcNow;
            List<CompileMessageData> errors = Bridge.CurrentCompileErrors(out string source);
            var fresh = store.assemblies
                .Where(a => (Bridge.ParseUtc(a.finishedUtc) ?? DateTime.MinValue) >= started)
                .SelectMany(a => a.messages)
                .ToList();
            foreach (CompileMessageData error in fresh.Where(m => m.type == "error" && EditorUtility.scriptCompilationFailed))
            {
                if (!errors.Any(e => e.file == error.file && e.line == error.line && e.message == error.message))
                {
                    errors.Add(error);
                }
            }

            var warnings = fresh.Where(m => m.type == "warning").ToList();
            result.compileErrorCount = errors.Count;
            result.compileWarningCount = warnings.Count;
            result.compileMessages.AddRange(errors.Take(100));
            result.compileMessages.AddRange(warnings.Take(50));
            if (warnings.Count > 50)
            {
                result.notes.Add($"{warnings.Count - 50} more warnings not listed");
            }

            if (source != "bridge" && errors.Count > 0)
            {
                result.notes.Add("compile errors read from " + source);
            }
        }

        // =============================================================================================================
        // Shared helpers
        // =============================================================================================================

        public static void SetPhase(RunningState s, string phase, string label)
        {
            s.phase = phase;
            s.phaseUtc = Bridge.Now();
            Bridge.SetLabel(label);
            Bridge.SaveCurrent();
        }

        /// <summary>True once the editor has been free of compiling and importing for <paramref name="quietSeconds"/>.</summary>
        public static bool Settled(RunningState s, double minSeconds, double quietSeconds)
        {
            bool compiling = EditorApplication.isCompiling && !EditorApplication.isPlaying;
            if (compiling || EditorApplication.isUpdating)
            {
                s.lastBusyUtc = Bridge.Now();
                Bridge.MarkDirty();
                return false;
            }

            return Bridge.SecondsSince(s.phaseUtc) >= minSeconds && Bridge.SecondsSince(s.lastBusyUtc) >= quietSeconds;
        }

        public static List<string> DirtyScenes()
        {
            var list = new List<string>();
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                Scene scene = SceneManager.GetSceneAt(i);
                if (scene.isDirty)
                {
                    list.Add(string.IsNullOrEmpty(scene.path) ? "(untitled) " + scene.name : scene.path);
                }
            }

            return list;
        }

        /// <summary>Refuses a command that could throw away unsaved scene edits of a human.</summary>
        public static bool BlockOnDirtyScenes(RunningState s)
        {
            if (s.request.force)
            {
                return false;
            }

            List<string> dirty = DirtyScenes();
            if (dirty.Count == 0)
            {
                return false;
            }

            Bridge.Finish("blocked", "unsaved changes in the open scene(s) " + string.Join(", ", dirty) +
                ": save them in the editor first (or pass --force; a test run would then show a save dialog)");
            return true;
        }

        private static void SaveSceneSetup(RunningState s)
        {
            s.sceneSetupPaths.Clear();
            s.sceneSetupLoaded.Clear();
            s.sceneSetupActive = -1;
            if (EditorApplication.isPlaying)
            {
                // GetSceneManagerSetup throws in Play mode; there is nothing to restore there (RestoreSceneSetup skips it too).
                return;
            }

            SceneSetup[] setup = EditorSceneManager.GetSceneManagerSetup();
            for (int i = 0; i < setup.Length; i++)
            {
                s.sceneSetupPaths.Add(setup[i].path);
                s.sceneSetupLoaded.Add(setup[i].isLoaded);
                if (setup[i].isActive)
                {
                    s.sceneSetupActive = i;
                }
            }
        }

        private static void RestoreSceneSetup(RunningState s)
        {
            if (s.sceneSetupPaths.Count == 0 || s.sceneSetupPaths.Any(string.IsNullOrEmpty) || EditorApplication.isPlaying)
            {
                return;
            }

            SceneSetup[] now = EditorSceneManager.GetSceneManagerSetup();
            bool same = now.Length == s.sceneSetupPaths.Count &&
                now.Select(x => x.path).SequenceEqual(s.sceneSetupPaths);
            if (same)
            {
                return;
            }

            var setup = new SceneSetup[s.sceneSetupPaths.Count];
            for (int i = 0; i < setup.Length; i++)
            {
                setup[i] = new SceneSetup
                {
                    path = s.sceneSetupPaths[i],
                    isLoaded = s.sceneSetupLoaded[i],
                    isActive = i == s.sceneSetupActive || (s.sceneSetupActive < 0 && i == 0),
                };
            }

            EditorSceneManager.RestoreSceneManagerSetup(setup);
            s.notes.Add("the method changed the open scenes; reopened " + string.Join(", ", s.sceneSetupPaths));
        }

        // =============================================================================================================
        // refresh
        // =============================================================================================================

        private static void StartRefresh(RunningState s)
        {
            if (EditorApplication.isPlaying)
            {
                Bridge.Finish("blocked", "Play mode is on: changed scripts compile when Play ends. Send stop first, then refresh " +
                    "(a probe needs no compile at all: unity-bridge run)");
                return;
            }

            s.compileStartsAtStart = Bridge.LoadCompileStore().starts;
            SetPhase(s, "importing", "refresh: importing changed files");
            AssetDatabase.Refresh();
            SetPhase(s, "waiting", "refresh: waiting for the compiler");
        }

        private static void TickRefresh(RunningState s)
        {
            if (!Settled(s, 2.0, 1.0))
            {
                Bridge.SetLabel(EditorApplication.isCompiling ? "refresh: compiling scripts" : "refresh: importing");
                return;
            }

            bool failed = EditorUtility.scriptCompilationFailed;
            CompileStore store = Bridge.LoadCompileStore();
            bool compiled = store.starts > s.compileStartsAtStart;
            string what = compiled ? "scripts compiled" : "nothing to compile";
            Bridge.Finish(failed ? "failed" : "ok", failed ? what + " with errors" : what + ", no compile errors");
        }

        // =============================================================================================================
        // execute
        // =============================================================================================================

        private static void StartExecute(RunningState s)
        {
            string full = s.request.method;
            if (string.IsNullOrEmpty(full) || !full.Contains("."))
            {
                Bridge.Finish("error", "execute needs the full name of a public static method, for example Namespace.Type.Method");
                return;
            }

            MethodInfo method = FindMethod(full, s.request.arg != null, out string problem);
            if (method == null)
            {
                Bridge.Finish("error", problem);
                return;
            }

            if (BlockOnDirtyScenes(s))
            {
                return;
            }

            List<ExitGuard.Finding> exits = ExitGuard.Scan(method, 5);
            foreach (ExitGuard.Finding f in exits.Where(f => f.Guarded))
            {
                s.notes.Add("calls EditorApplication.Exit only behind Application.isBatchMode (false in this editor): " + f.Chain);
            }

            ExitGuard.Finding unguarded = exits.FirstOrDefault(f => !f.Guarded);
            if (unguarded != null)
            {
                Bridge.Finish("blocked", "refused: this method would quit the open editor (" + unguarded.Chain +
                    "). Call the variant without Exit instead.");
                return;
            }

            s.compileStartsAtStart = Bridge.LoadCompileStore().starts;
            SaveSceneSetup(s);
            Bridge.SetLabel("execute: " + method.DeclaringType?.Name + "." + method.Name);
            Bridge.SaveCurrent();
            try
            {
                object[] args = method.GetParameters().Length == 1 ? new object[] { s.request.arg } : Array.Empty<object>();
                object value = method.Invoke(null, args);
                s.returnValue = value?.ToString();
            }
            catch (TargetInvocationException e)
            {
                s.exception = (e.InnerException ?? e).ToString();
            }
            catch (Exception e)
            {
                s.exception = e.ToString();
            }

            SetPhase(s, "settling", "execute: waiting for imports to settle");
        }

        private static void TickExecute(RunningState s)
        {
            double settle = s.request.settle >= 0 ? s.request.settle : 1.0;
            if (!Settled(s, settle, 0.5))
            {
                return;
            }

            try
            {
                RestoreSceneSetup(s);
            }
            catch (Exception e)
            {
                s.notes.Add("could not reopen the scenes: " + e.Message);
            }

            string name = s.request.method;
            if (s.exception != null)
            {
                Bridge.Finish("failed", name + " threw " + s.exception.Split('\n')[0].Trim());
            }
            else if (s.exceptionLogs > 0)
            {
                Bridge.Finish("failed", $"{name} returned, but logged {s.exceptionLogs} exception(s); see logs");
            }
            else
            {
                string errors = s.errorLogs > 0 ? $", {s.errorLogs} error log(s)" : "";
                Bridge.Finish("ok", $"{name} returned{(s.returnValue != null ? " " + s.returnValue : "")}{errors}");
            }
        }

        private static MethodInfo FindMethod(string full, bool hasArg, out string problem)
        {
            int dot = full.LastIndexOf('.');
            string typeName = full.Substring(0, dot);
            string methodName = full.Substring(dot + 1);
            Type type = null;
            foreach (Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                type = assembly.GetType(typeName, false) ?? assembly.GetType(ReplaceLastDot(typeName), false);
                if (type != null)
                {
                    break;
                }
            }

            if (type == null)
            {
                problem = $"type {typeName} not found in the loaded assemblies (did the last refresh compile?)";
                return null;
            }

            var candidates = type.GetMethods(BindingFlags.Public | BindingFlags.Static)
                .Where(m => m.Name == methodName && !m.ContainsGenericParameters)
                .Where(m =>
                {
                    ParameterInfo[] p = m.GetParameters();
                    return p.Length == 0 || (p.Length == 1 && p[0].ParameterType == typeof(string));
                })
                .ToList();
            MethodInfo method = candidates.FirstOrDefault(m => m.GetParameters().Length == (hasArg ? 1 : 0))
                ?? candidates.FirstOrDefault();
            problem = method == null
                ? $"no public static method {methodName}() or {methodName}(string) on {type.FullName}"
                : null;
            return method;
        }

        private static string ReplaceLastDot(string typeName)
        {
            int dot = typeName.LastIndexOf('.');
            return dot < 0 ? typeName : typeName.Substring(0, dot) + "+" + typeName.Substring(dot + 1);
        }

        // =============================================================================================================
        // play / stop
        // =============================================================================================================

        private static void StartPlay(RunningState s)
        {
            if (EditorApplication.isPlaying)
            {
                Bridge.Finish("ok", Bridge.BridgePlay ? "already in Play mode (started by the bridge)" : "already in Play mode (started by a human); nothing done");
                return;
            }

            if (!string.IsNullOrEmpty(s.request.scene))
            {
                if (BlockOnDirtyScenes(s))
                {
                    return;
                }

                EditorSceneManager.OpenScene(s.request.scene, OpenSceneMode.Single);
            }

            if (s.request.fast)
            {
                BeginFastEnter(s);
            }

            Bridge.BeginBridgePlay(s.request.hideDebugConsole, s.request.client);
            SetPhase(s, "entering", "entering Play mode");
            EditorApplication.EnterPlaymode();
        }

        private const string FastEnterKey = "AgentBridge.FastEnter";

        /// <summary>play --fast: this one entry skips the domain reload (Enter Play Mode Options), then the setting is put back.</summary>
        private static void BeginFastEnter(RunningState s)
        {
            SessionState.SetString(FastEnterKey, (EditorSettings.enterPlayModeOptionsEnabled ? "1" : "0") + ";" + (int) EditorSettings.enterPlayModeOptions);
            EditorSettings.enterPlayModeOptionsEnabled = true;
            EditorSettings.enterPlayModeOptions = EnterPlayModeOptions.DisableDomainReload;
            s.notes.Add("fast entry: no domain reload, so static fields keep their values from the last Play session; do not use it for a final verification");
        }

        private static void EndFastEnter()
        {
            string saved = SessionState.GetString(FastEnterKey, "");
            if (saved.Length == 0)
            {
                return;
            }

            SessionState.EraseString(FastEnterKey);
            string[] parts = saved.Split(';');
            EditorSettings.enterPlayModeOptions = (EnterPlayModeOptions) int.Parse(parts[1]);
            EditorSettings.enterPlayModeOptionsEnabled = parts[0] == "1";
        }

        private static void TickPlay(RunningState s)
        {
            if (EditorApplication.isPlaying && !EditorApplication.isCompiling)
            {
                if (Bridge.SecondsSince(s.phaseUtc) >= (s.request.fast ? 0.3 : 1.0))
                {
                    EndFastEnter();
                    Bridge.Finish("ok", "in Play mode, muted, running in the background: " + SceneManager.GetActiveScene().name);
                }

                return;
            }

            double elapsed = Bridge.SecondsSince(s.phaseUtc);
            if (!EditorApplication.isPlayingOrWillChangePlaymode && elapsed > 10)
            {
                EndFastEnter();
                Bridge.EndBridgePlay();
                Bridge.Finish("failed", "the editor did not enter Play mode" +
                    (EditorUtility.scriptCompilationFailed ? ": the project has compile errors" : ""));
            }
            else if (elapsed > 180)
            {
                Bridge.Finish("error", "Play mode not entered after 180 s");
            }
        }

        /// <summary>quit: closes the editor so the client can start a fresh one (restart). Never during unsaved work.</summary>
        private static void Quit(RunningState s)
        {
            if (EditorApplication.isPlaying && !s.request.force)
            {
                Bridge.Finish("blocked", "the editor is in Play mode; stop it first or pass --force");
                return;
            }

            if (BlockOnDirtyScenes(s))
            {
                return;
            }

            Bridge.Log("quit requested by " + s.request.client);
            Bridge.Finish("ok", "the editor is closing");
            Bridge.QuitAt = EditorApplication.timeSinceStartup + 0.5;
        }

        private static void StartStop(RunningState s)
        {
            if (!EditorApplication.isPlaying)
            {
                Bridge.EndBridgePlay();
                Bridge.Finish("ok", "not in Play mode");
                return;
            }

            SetPhase(s, "exiting", "leaving Play mode");
            EditorApplication.ExitPlaymode();
        }

        private static void TickStop(RunningState s)
        {
            if (!EditorApplication.isPlaying && !EditorApplication.isPlayingOrWillChangePlaymode && Bridge.SecondsSince(s.phaseUtc) >= 0.5)
            {
                Bridge.EndBridgePlay();
                Bridge.Finish("ok", "Play mode stopped; mute restored to " + EditorUtility.audioMasterMute);
            }
            else if (Bridge.SecondsSince(s.phaseUtc) > 120)
            {
                Bridge.Finish("error", "Play mode did not end after 120 s");
            }
        }

        // =============================================================================================================
        // screenshot
        // =============================================================================================================

        private static EditorWindow FindGameView()
        {
            Type type = typeof(EditorWindow).Assembly.GetType("UnityEditor.GameView");
            return type == null ? null : Resources.FindObjectsOfTypeAll(type).OfType<EditorWindow>().FirstOrDefault();
        }

        public static void RepaintGameView()
        {
            FindGameView()?.Repaint();
        }

        private static void StartScreenshot(RunningState s)
        {
            if (string.IsNullOrEmpty(s.request.path))
            {
                Bridge.Finish("error", "screenshot needs an output path");
                return;
            }

            BridgeRequest r = s.request;
            if (!string.IsNullOrEmpty(r.camera) || r.sceneView || !string.IsNullOrEmpty(r.angles) || !string.IsNullOrEmpty(r.target) || r.isolate)
            {
                // A camera rendered straight into a texture: no Game view, no Play mode needed.
                BridgeShots.Run(s);
                return;
            }

            string path = Path.GetFullPath(Path.IsPathRooted(s.request.path) ? s.request.path : Path.Combine(Bridge.ProjectRoot, s.request.path));
            s.request.path = path;
            Directory.CreateDirectory(Path.GetDirectoryName(path) ?? Bridge.ProjectRoot);
            Bridge.TryDelete(path);

            EditorWindow gameView = FindGameView();
            if (gameView == null)
            {
                Bridge.Finish("error", "no Game view is open in the editor");
                return;
            }

            ScreenCapture.CaptureScreenshot(path, 1);
            gameView.Repaint();
            SetPhase(s, "capturing", "screenshot of the Game view");
        }

        private static void TickScreenshot(RunningState s)
        {
            string path = s.request.path;
            FindGameView()?.Repaint();
            if (File.Exists(path))
            {
                long size = new FileInfo(path).Length;
                if (size > 0 && size == s.lastFileSize)
                {
                    FinishScreenshot(s, "ScreenCapture.CaptureScreenshot");
                    return;
                }

                s.lastFileSize = size;
                return;
            }

            if (Bridge.SecondsSince(s.phaseUtc) < 6)
            {
                return;
            }

            // The Game view did not repaint (Unity in the background in Edit mode): read its render texture instead.
            string problem = CaptureGameViewTexture(path);
            if (problem == null)
            {
                FinishScreenshot(s, "Game view render texture (the Game view did not repaint)");
            }
            else
            {
                Bridge.Finish("error", "screenshot failed: " + problem);
            }
        }

        private static void FinishScreenshot(RunningState s, string how)
        {
            (int w, int h) = PngSize(s.request.path);
            s.request.width = w;
            s.request.height = h;
            Bridge.Finish("ok", $"{w}x{h} PNG via {how}: {s.request.path}");
        }

        private static string CaptureGameViewTexture(string path)
        {
            EditorWindow gameView = FindGameView();
            if (gameView == null)
            {
                return "no Game view";
            }

            FieldInfo field = null;
            for (Type t = gameView.GetType(); t != null && field == null; t = t.BaseType)
            {
                field = t.GetField("m_TargetTexture", BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public);
            }

            if (!(field?.GetValue(gameView) is RenderTexture texture) || !texture.IsCreated())
            {
                return "the Game view has no render texture yet (it has never been drawn)";
            }

            RenderTexture previous = RenderTexture.active;
            var readback = new Texture2D(texture.width, texture.height, TextureFormat.RGBA32, false);
            try
            {
                RenderTexture.active = texture;
                readback.ReadPixels(new Rect(0, 0, texture.width, texture.height), 0, 0);
                readback.Apply();
                File.WriteAllBytes(path, readback.EncodeToPNG());
                return null;
            }
            catch (Exception e)
            {
                return e.Message;
            }
            finally
            {
                RenderTexture.active = previous;
                UnityEngine.Object.DestroyImmediate(readback);
            }
        }

        private static (int, int) PngSize(string path)
        {
            try
            {
                using (var stream = File.OpenRead(path))
                {
                    var header = new byte[24];
                    if (stream.Read(header, 0, 24) == 24)
                    {
                        int w = (header[16] << 24) | (header[17] << 16) | (header[18] << 8) | header[19];
                        int h = (header[20] << 24) | (header[21] << 16) | (header[22] << 8) | header[23];
                        return (w, h);
                    }
                }
            }
            catch (Exception)
            {
                // Unknown size.
            }

            return (0, 0);
        }

        // =============================================================================================================
        // open-scene
        // =============================================================================================================

        private static void OpenScene(RunningState s)
        {
            string scene = s.request.scene;
            if (string.IsNullOrEmpty(scene) || !File.Exists(Path.Combine(Bridge.ProjectRoot, scene)))
            {
                Bridge.Finish("error", $"no scene file '{scene}' (use a path like Assets/Scenes/Initialization.unity)");
                return;
            }

            if (EditorApplication.isPlaying)
            {
                Bridge.Finish("blocked", "the editor is in Play mode; run unity-bridge stop first");
                return;
            }

            if (BlockOnDirtyScenes(s))
            {
                return;
            }

            EditorSceneManager.OpenScene(scene, OpenSceneMode.Single);
            Bridge.Finish("ok", "open scene: " + SceneManager.GetActiveScene().path);
        }

        // =============================================================================================================
        // game-view-size
        // =============================================================================================================

        private static void GameViewSize(RunningState s)
        {
            int width = s.request.width;
            int height = s.request.height;
            if (width <= 0 || height <= 0)
            {
                Bridge.Finish("error", "game-view-size needs WIDTHxHEIGHT, for example 1080x2316");
                return;
            }

            if (PlayModeWindow.GetViewType() != PlayModeWindow.PlayModeViewTypes.GameView)
            {
                PlayModeWindow.SetViewType(PlayModeWindow.PlayModeViewTypes.GameView);
                s.notes.Add("switched the Play mode view from the Simulator to the Game view");
            }

            PlayModeWindow.SetCustomRenderingResolution((uint) width, (uint) height, $"Agent {width}x{height}");
            PlayModeWindow.GetRenderingResolution(out uint w, out uint h);
            FindGameView()?.Repaint();
            Bridge.Finish(w == width && h == height ? "ok" : "failed",
                $"Game view rendering resolution {w}x{h} (asked {width}x{height}) through PlayModeWindow.SetCustomRenderingResolution");
        }
    }
}
