// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using UnityEditor;
using UnityEditor.Compilation;
using UnityEditor.SceneManagement;
using UnityEditorInternal;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace AgentBridge
{
    /// <summary>
    /// The agent bridge: lets agents drive this open, visible editor through files instead of starting their own
    /// Unity. Commands arrive as JSON files in AgentBridge/inbox (one at a time, in name order), results go to
    /// AgentBridge/outbox, every step is logged to AgentBridge/bridge.log. The running command lives in
    /// AgentBridge/state/current.json, so domain reloads and Play mode entry and exit do not lose it.
    /// </summary>
    [InitializeOnLoad]
    internal static class Bridge
    {
        public const string Version = "2.0";

        private const string SessionKey = "AgentBridge.Session";
        private const string BridgePlayKey = "AgentBridge.BridgePlay";
        private const string PrevMuteKey = "AgentBridge.PrevMute";
        private const string PrevRunInBackgroundKey = "AgentBridge.PrevRunInBackground";
        private const string ReloadsKey = "AgentBridge.Reloads";
        private const string HideConsoleKey = "AgentBridge.HideDebugConsole";
        private const string MuteGuardUntilKey = "AgentBridge.MuteGuardUntil";
        private const string ReloadStartKey = "AgentBridge.ReloadStart";
        private const string ReloadTimesKey = "AgentBridge.ReloadTimes";
        private const string PlayOwnerKey = "AgentBridge.PlayOwner";
        private const string PlayStartKey = "AgentBridge.PlayStart";
        private const string LastClientKey = "AgentBridge.LastClient";
        private const string LastCommandKey = "AgentBridge.LastCommand";
        private const int MaxLogLines = 400;

        /// <summary>A domain reload slower than this (median of the last five) means the editor needs a restart.</summary>
        public const double SlowReloadSeconds = 30;

        public static readonly string ProjectRoot = Path.GetFullPath(Path.Combine(Application.dataPath, ".."));
        public static readonly string Root = Path.Combine(ProjectRoot, "AgentBridge");
        public static readonly string Inbox = Path.Combine(Root, "inbox");
        public static readonly string Outbox = Path.Combine(Root, "outbox");
        public static readonly string StateDir = Path.Combine(Root, "state");
        public static readonly string ResultsDir = Path.Combine(Root, "results");
        private static readonly string CurrentFile = Path.Combine(StateDir, "current.json");
        private static readonly string CompileFile = Path.Combine(StateDir, "compile.json");
        private static readonly string HeartbeatFile = Path.Combine(Root, "heartbeat.json");
        private static readonly string LogFile = Path.Combine(Root, "bridge.log");

        private static readonly Encoding NoBom = new UTF8Encoding(false);
        private static readonly object LogLock = new object();
        private static readonly List<string> PendingLogs = new List<string>();
        private static readonly HashSet<string> Notified = new HashSet<string>();

        private static double _nextTick;
        private static double _nextHeartbeat;
        private static double _nextSave;
        private static bool _dirty;
        private static string _label = "idle";
        private static string _waiting;

        /// <summary>Editor time at which the quit command closes the editor; 0 when no quit is pending.</summary>
        public static double QuitAt;

        public static RunningState Current { get; private set; }
        public static string SessionId { get; private set; }
        public static string LastResultLine { get; private set; } = "";
        public static event Action LabelChanged;

        static Bridge()
        {
            // Asset import workers and batch-mode Unity processes load this assembly too: only the visible editor runs the bridge.
            if (!IsBridgeProcess)
            {
                return;
            }

            foreach (string dir in new[] { Root, Inbox, Outbox, StateDir, ResultsDir })
            {
                Directory.CreateDirectory(dir);
            }

            SessionId = SessionState.GetString(SessionKey, "");
            bool newSession = string.IsNullOrEmpty(SessionId);
            if (newSession)
            {
                SessionId = Guid.NewGuid().ToString("N");
                SessionState.SetString(SessionKey, SessionId);
            }

            // A script that changes while someone plays must never recompile under the running game (that breaks the
            // Play session): compile when Play mode ends. Editor preference "Script Changes While Playing".
            if (EditorPrefs.GetInt("ScriptCompilationDuringPlay", 0) != 1)
            {
                EditorPrefs.SetInt("ScriptCompilationDuringPlay", 1);
                Log("editor preference set: script changes during Play mode compile after Play ends");
            }

            SessionState.SetInt(ReloadsKey, SessionState.GetInt(ReloadsKey, 0) + 1);
            RecordReload();
            ClearStaleCompileErrors();

            Application.logMessageReceivedThreaded += OnLog;
            EditorApplication.update += Tick;
            EditorApplication.playModeStateChanged += OnPlayModeChanged;
            AssemblyReloadEvents.beforeAssemblyReload += OnBeforeReload;
            CompilationPipeline.compilationStarted += OnCompilationStarted;
            CompilationPipeline.assemblyCompilationFinished += OnAssemblyCompiled;
            CompilationPipeline.compilationFinished += OnCompilationFinished;
            EditorApplication.wantsToQuit += OnWantsToQuit;
            BridgeTests.Register();

            Current = Load<RunningState>(CurrentFile);
            if (Current != null && Current.sessionId != SessionId)
            {
                RunningState stale = Current;
                Current = null;
                WriteResult(stale, "interrupted", "the editor restarted while this command ran; it did not finish");
                TryDelete(CurrentFile);
            }

            if (newSession)
            {
                SessionState.EraseString(ReloadTimesKey);
                Log($"bridge {Version} started, editor pid {System.Diagnostics.Process.GetCurrentProcess().Id}, project {ProjectRoot}");
                PruneOutbox();
            }

            SetLabel(Current != null ? Current.label ?? Current.request.command : "idle");
            EditorApplication.delayCall += WriteReferences;
        }

        // =============================================================================================================
        // Health: how long domain reloads take in this editor session
        // =============================================================================================================

        private static void RecordReload()
        {
            string start = SessionState.GetString(ReloadStartKey, "");
            SessionState.EraseString(ReloadStartKey);
            if (!long.TryParse(start, out long ticks))
            {
                return;
            }

            double seconds = Math.Max(0, (DateTime.UtcNow - new DateTime(ticks, DateTimeKind.Utc)).TotalSeconds);
            List<double> times = ReloadTimes();
            times.Add(seconds);
            if (times.Count > 20)
            {
                times.RemoveRange(0, times.Count - 20);
            }

            SessionState.SetString(ReloadTimesKey, string.Join(";", times.Select(t => t.ToString("0.0", CultureInfo.InvariantCulture))));
        }

        private static List<double> ReloadTimes()
        {
            var list = new List<double>();
            foreach (string part in SessionState.GetString(ReloadTimesKey, "").Split(new[] { ';' }, StringSplitOptions.RemoveEmptyEntries))
            {
                if (double.TryParse(part, NumberStyles.Float, CultureInfo.InvariantCulture, out double value))
                {
                    list.Add(value);
                }
            }

            return list;
        }

        private static void FillHealth(EditorStatusData status)
        {
            List<double> times = ReloadTimes();
            status.health = "ok";
            status.healthReason = "";
            if (times.Count == 0)
            {
                return;
            }

            status.lastReloadSeconds = times[times.Count - 1];
            List<double> recent = times.Skip(Math.Max(0, times.Count - 5)).OrderBy(t => t).ToList();
            status.reloadMedianSeconds = recent[recent.Count / 2];
            if (recent.Count >= 3 && status.reloadMedianSeconds >= SlowReloadSeconds)
            {
                status.health = "slow";
                status.healthReason = $"domain reloads take {status.reloadMedianSeconds:0} s (median of the last {recent.Count}); a restart brings them back to a few seconds";
            }
        }

        /// <summary>The assemblies loaded in this editor, for the client that compiles snippets outside it.</summary>
        private static void WriteReferences()
        {
            try
            {
                var paths = new SortedSet<string>(StringComparer.Ordinal);
                foreach (System.Reflection.Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
                {
                    string location = assembly.IsDynamic ? null : assembly.Location;
                    if (!string.IsNullOrEmpty(location) && File.Exists(location))
                    {
                        paths.Add(Path.GetFullPath(location));
                    }
                }

                string file = Path.Combine(StateDir, "references.txt");
                string text = string.Join("\n", paths) + "\n";
                if (!File.Exists(file) || File.ReadAllText(file) != text)
                {
                    File.WriteAllText(file, text, NoBom);
                }
            }
            catch (Exception e)
            {
                Log("could not write the reference list: " + e.Message);
            }
        }

        // =============================================================================================================
        // Flags shared with the commands
        // =============================================================================================================

        public static bool IsBridgeProcess => !Application.isBatchMode && !AssetDatabase.IsAssetImportWorkerProcess();

        public static bool BridgePlay
        {
            get => SessionState.GetBool(BridgePlayKey, false);
            private set => SessionState.SetBool(BridgePlayKey, value);
        }

        public static bool HumanPlaying => EditorApplication.isPlaying && !BridgePlay;

        public static string Label => _label;

        /// <summary>Bridge-started Play mode: muted, running in the background; restored by <see cref="EndBridgePlay"/>.</summary>
        public static void BeginBridgePlay(bool hideDebugConsole = false, string owner = null)
        {
            SessionState.SetBool(HideConsoleKey, hideDebugConsole);
            if (BridgePlay)
            {
                return;
            }

            SessionState.SetString(PlayOwnerKey, owner ?? "");
            SessionState.SetString(PlayStartKey, Now());

            SessionState.SetInt(PrevMuteKey, EditorUtility.audioMasterMute ? 1 : 0);
            EditorUtility.audioMasterMute = true;
            BridgePlay = true;
            Log($"bridge Play mode begins: editor muted (was {(SessionState.GetInt(PrevMuteKey, 0) == 1 ? "muted" : "not muted")})");
        }

        public static void EndBridgePlay()
        {
            if (!BridgePlay)
            {
                return;
            }

            bool wasMuted = SessionState.GetInt(PrevMuteKey, 0) == 1;
            EditorUtility.audioMasterMute = wasMuted;
            BridgePlay = false;
            SessionState.SetBool(HideConsoleKey, false);
            // Test cleanups (QaEditorSetup) restore their own saved mute state a moment later: keep ours for a few seconds.
            SessionState.SetFloat(MuteGuardUntilKey, (float) EditorApplication.timeSinceStartup + 10f);
            Log($"bridge Play mode ends: mute restored to {wasMuted}");
        }

        private static void OnPlayModeChanged(PlayModeStateChange change)
        {
            if (change == PlayModeStateChange.EnteredPlayMode && BridgePlay)
            {
                // Run In Background is off in this project: without this the game stops updating whenever another app is
                // in front. Runtime value only, so ProjectSettings.asset is not touched.
                SessionState.SetBool(PrevRunInBackgroundKey, Application.runInBackground);
                Application.runInBackground = true;
                EditorUtility.audioMasterMute = true;
            }
            else if (change == PlayModeStateChange.ExitingPlayMode && BridgePlay)
            {
                Application.runInBackground = SessionState.GetBool(PrevRunInBackgroundKey, Application.runInBackground);
            }
            else if (change == PlayModeStateChange.EnteredEditMode && BridgePlay)
            {
                bool testsRunning = Current != null && Current.request.command == "run-tests";
                if (!testsRunning)
                {
                    EndBridgePlay();
                }
            }

            if (change == PlayModeStateChange.EnteredPlayMode || change == PlayModeStateChange.EnteredEditMode)
            {
                Log($"play mode: {change} ({(BridgePlay ? "bridge" : "human or test runner")})");
            }
        }

        // =============================================================================================================
        // Main loop
        // =============================================================================================================

        private static void Tick()
        {
            double now = EditorApplication.timeSinceStartup;
            if (now < _nextTick)
            {
                return;
            }

            _nextTick = now + 0.02;
            if (QuitAt > 0 && now >= QuitAt)
            {
                // The result of the quit command is already written; the client starts a fresh editor next.
                QuitAt = 0;
                Log("closing the editor now (quit command)");
                EditorApplication.Exit(0);
                return;
            }

            DrainLogs();

            try
            {
                ProcessInbox();
                if (Current != null)
                {
                    BridgeCommands.Tick(Current);
                }
            }
            catch (Exception e)
            {
                if (Current != null)
                {
                    Current.exception = e.ToString();
                    Finish("error", "bridge error: " + e.Message);
                }
                else
                {
                    Log("bridge error: " + e);
                }
            }

            if (Current != null && !EditorApplication.isPlaying)
            {
                // Keeps the editor loop ticking while a command runs and Unity is in the background.
                EditorApplication.QueuePlayerLoopUpdate();
            }

            if (_dirty && now >= _nextSave)
            {
                SaveCurrent();
            }

            UpdateIdleLabel();
            GuardMute(now);

            if (now >= _nextHeartbeat)
            {
                HideDebugConsole();
                DeleteLeftoverTestScenes();
                _nextHeartbeat = now + 2.0;
                WriteJson(HeartbeatFile, CaptureStatus());
            }
        }

        private static void GuardMute(double now)
        {
            if (BridgePlay || EditorApplication.isPlaying || now > SessionState.GetFloat(MuteGuardUntilKey, 0f))
            {
                return;
            }

            bool wanted = SessionState.GetInt(PrevMuteKey, 0) == 1;
            if (EditorUtility.audioMasterMute != wanted)
            {
                EditorUtility.audioMasterMute = wanted;
                Log($"mute set back to {wanted} after a test cleanup changed it");
            }
        }

        /// <summary>Bridge Play mode with hideDebugConsole: the in-game debug console (dev builds) is switched off.</summary>
        private static void HideDebugConsole()
        {
            if (!BridgePlay || !EditorApplication.isPlaying || !SessionState.GetBool(HideConsoleKey, false))
            {
                return;
            }

            foreach (System.Reflection.Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                Type type = assembly.GetType("IngameDebugConsole.DebugLogManager", false);
                if (type == null)
                {
                    continue;
                }

                foreach (UnityEngine.Object found in UnityEngine.Object.FindObjectsByType(type, FindObjectsInactive.Exclude, FindObjectsSortMode.None))
                {
                    if (found is Component component && component.gameObject.activeSelf)
                    {
                        component.gameObject.SetActive(false);
                        Log("in-game debug console hidden for bridge Play mode");
                    }
                }

                return;
            }
        }

        /// <summary>The test runner's temporary InitTestScene*.unity, if a run left one in Assets.</summary>
        private static void DeleteLeftoverTestScenes()
        {
            if (EditorApplication.isPlayingOrWillChangePlaymode || Current != null || EditorApplication.isUpdating)
            {
                return;
            }

            foreach (string file in Directory.GetFiles(Application.dataPath, "InitTestScene*.unity"))
            {
                string asset = "Assets/" + Path.GetFileName(file);
                if (SceneManager.GetSceneByPath(asset).isLoaded)
                {
                    continue;
                }

                AssetDatabase.DeleteAsset(asset);
                Log("deleted the test runner's leftover " + asset);
            }
        }

        private static void ProcessInbox()
        {
            string[] files = Directory.GetFiles(Inbox, "*.json");
            Array.Sort(files, StringComparer.Ordinal);
            bool blockedHead = false;
            foreach (string file in files)
            {
                BridgeRequest request;
                try
                {
                    request = JsonUtility.FromJson<BridgeRequest>(File.ReadAllText(file));
                }
                catch (Exception e)
                {
                    Log($"unreadable command file {Path.GetFileName(file)}: {e.Message}");
                    TryDelete(file);
                    continue;
                }

                if (request == null || string.IsNullOrEmpty(request.command))
                {
                    TryDelete(file);
                    continue;
                }

                if (string.IsNullOrEmpty(request.id))
                {
                    request.id = Path.GetFileNameWithoutExtension(file);
                }

                if (request.command == "status")
                {
                    // Read-only: answered at once, even while another command runs.
                    TryDelete(file);
                    var state = NewState(request);
                    state.startedUtc = Now();
                    WriteResult(state, "ok", _label);
                    continue;
                }

                if (request.command == "console")
                {
                    // Reads (or clears) the Console window: answered at once like status, also while another command
                    // runs, while a human plays and while the editor compiles.
                    TryDelete(file);
                    var state = NewState(request);
                    state.startedUtc = Now();
                    BridgeConsole.Handle(state);
                    continue;
                }

                if (request.command == "kit" && request.op == "wait")
                {
                    // A wait only watches: it never holds the queue, so other commands (above all stop) keep running
                    // while it waits. Its file stays in the inbox until it ends, which also carries it over a reload.
                    TickWaiter(file, request);
                    continue;
                }

                if (Current != null || blockedHead)
                {
                    continue;
                }

                string wait = WaitReason(request);
                if (wait != null)
                {
                    blockedHead = true;
                    _waiting = wait;
                    if (wait == "busy-human-playing" && Notified.Add(request.id))
                    {
                        WriteNotice(request, wait, "a human is in Play mode; the command stays queued until Play mode ends (use --force to run it anyway)");
                    }

                    continue;
                }

                _waiting = null;
                TryDelete(file);
                TryDelete(Path.Combine(Outbox, request.id + ".notice.json"));
                Notified.Remove(request.id);
                Current = NewState(request);
                if (request.command != "status")
                {
                    SessionState.SetString(LastClientKey, request.client ?? "");
                    SessionState.SetString(LastCommandKey, request.command + "|" + Now());
                }

                Current.startedUtc = Now();
                Current.phaseUtc = Current.startedUtc;
                Log($"[{request.id}] start {Describe(request)}", true);
                SaveCurrent();
                SetLabel(request.command);
                BridgeCommands.Start(Current);
            }

            if (files.Length == 0 || (Current != null && !blockedHead))
            {
                _waiting = null;
            }
        }

        private static readonly Dictionary<string, double> WaiterNextCheck = new Dictionary<string, double>();

        private static void TickWaiter(string file, BridgeRequest request)
        {
            double now = EditorApplication.timeSinceStartup;
            if (WaiterNextCheck.TryGetValue(request.id, out double next) && now < next)
            {
                return;
            }

            WaiterNextCheck[request.id] = now + 0.1;
            double waited = SecondsSince(request.createdUtc);
            double limit = request.timeoutSeconds > 5 ? request.timeoutSeconds - 3 : 30;
            string status = null;
            string message = null;
            try
            {
                if (Kit.Condition(request.arg)())
                {
                    status = "ok";
                    message = "kit wait done";
                }
                else if (waited > limit)
                {
                    status = "failed";
                    message = $"waited {limit:0} s for {request.arg} and it did not happen";
                }
            }
            catch (Exception e)
            {
                status = "failed";
                message = e.Message;
            }

            if (status == null)
            {
                return;
            }

            WaiterNextCheck.Remove(request.id);
            TryDelete(file);
            RunningState state = NewState(request);
            state.startedUtc = state.receivedUtc;
            state.returnValue = status == "ok" ? $"{request.arg} after {waited:0.0} s" : null;
            Log($"[{request.id}] wait {request.arg} client={request.client}");
            WriteResult(state, status, message);
        }

        private static string WaitReason(BridgeRequest request)
        {
            // In Play mode a changed script waits for Play to end (see the preference set at start), and Unity reports
            // "compiling" for all that time. Commands must keep working then, above all stop.
            bool compiling = EditorApplication.isCompiling && !EditorApplication.isPlaying;
            if (compiling || EditorApplication.isUpdating)
            {
                return "editor-busy";
            }

            if (HumanPlaying && !request.force)
            {
                return "busy-human-playing";
            }

            return null;
        }

        private static RunningState NewState(BridgeRequest request)
        {
            return new RunningState
            {
                request = request,
                sessionId = SessionId,
                receivedUtc = request.createdUtc ?? Now(),
                phase = "start",
            };
        }

        // =============================================================================================================
        // Finishing and results
        // =============================================================================================================

        public static void Finish(string status, string message)
        {
            RunningState state = Current;
            if (state == null)
            {
                return;
            }

            DrainLogs();
            Current = null;
            TryDelete(CurrentFile);
            WriteResult(state, status, message);
            SetLabel("idle");
        }

        /// <summary>Writes the result of a command that is answered at once, outside the queue (status, console).</summary>
        public static void WriteResultNow(RunningState state, string status, string message)
        {
            WriteResult(state, status, message);
        }

        private static void WriteResult(RunningState state, string status, string message)
        {
            BridgeRequest request = state.request;
            DateTime finished = DateTime.UtcNow;
            DateTime started = ParseUtc(state.startedUtc) ?? finished;
            DateTime received = ParseUtc(state.receivedUtc) ?? started;
            var result = new BridgeResult
            {
                id = request.id,
                command = request.command,
                status = status,
                message = message,
                receivedUtc = state.receivedUtc,
                startedUtc = state.startedUtc,
                finishedUtc = finished.ToString("o", CultureInfo.InvariantCulture),
                queuedSeconds = Math.Max(0, (started - received).TotalSeconds),
                seconds = Math.Max(0, (finished - started).TotalSeconds),
                tests = state.tests ?? new TestSummary(),
                returnValue = state.returnValue,
                exception = state.exception,
                files = state.files ?? new List<string>(),
                console = state.console ?? new List<ConsoleEntryData>(),
                notes = state.notes ?? new List<string>(),
                logs = state.logs ?? new List<string>(),
                editor = CaptureStatus(),
            };
            BridgeCommands.FillResult(state, result);

            WriteJson(Path.Combine(Outbox, request.id + ".json"), result);
            TryDelete(Path.Combine(Outbox, request.id + ".notice.json"));
            LastResultLine = $"{DateTime.Now:HH:mm:ss} {request.command}: {status} ({result.seconds:0.0} s) {message}";
            if (request.command != "status")
            {
                Log($"[{request.id}] {request.command} -> {status} in {result.seconds:0.0} s (queued {result.queuedSeconds:0.0} s): {message}", true);
            }
        }

        private static void WriteNotice(BridgeRequest request, string status, string message)
        {
            var state = NewState(request);
            state.startedUtc = Now();
            var result = new BridgeResult
            {
                id = request.id,
                command = request.command,
                status = status,
                message = message,
                receivedUtc = state.receivedUtc,
                editor = CaptureStatus(),
            };
            WriteJson(Path.Combine(Outbox, request.id + ".notice.json"), result);
            Log($"[{request.id}] {request.command} waits: {status}");
        }

        // =============================================================================================================
        // Status
        // =============================================================================================================

        public static EditorStatusData CaptureStatus()
        {
            var status = new EditorStatusData
            {
                bridgeLabel = _label,
                bridgeVersion = Version,
                pid = System.Diagnostics.Process.GetCurrentProcess().Id,
                unityVersion = Application.unityVersion,
                projectPath = ProjectRoot,
                isCompiling = EditorApplication.isCompiling,
                isUpdating = EditorApplication.isUpdating,
                isPlaying = EditorApplication.isPlaying,
                isPaused = EditorApplication.isPaused,
                focused = InternalEditorUtility.isApplicationActive,
                compileFailed = EditorUtility.scriptCompilationFailed,
                queueLength = Math.Max(0, SafeCount(Inbox) - WaiterNextCheck.Count),
                runningId = Current?.request.id,
                runningCommand = Current?.request.command,
                bridgeStartedPlay = BridgePlay && EditorApplication.isPlaying,
                humanPlaying = HumanPlaying,
                playOwner = BridgePlay && EditorApplication.isPlaying ? SessionState.GetString(PlayOwnerKey, "") : "",
                playStartedUtc = BridgePlay && EditorApplication.isPlaying ? SessionState.GetString(PlayStartKey, "") : "",
                lastClient = SessionState.GetString(LastClientKey, ""),
                lastCommand = SessionState.GetString(LastCommandKey, "").Split('|')[0],
                lastCommandUtc = SessionState.GetString(LastCommandKey, "").Contains("|") ? SessionState.GetString(LastCommandKey, "").Split('|')[1] : "",
                muted = EditorUtility.audioMasterMute,
                runInBackground = Application.runInBackground,
                domainReloads = SessionState.GetInt(ReloadsKey, 0),
                editorUptimeSeconds = Math.Round(EditorApplication.timeSinceStartup, 1),
                utc = Now(),
            };

            FillHealth(status);
            (status.consoleErrors, status.consoleWarnings) = BridgeConsole.Counts();
            if (status.compileFailed)
            {
                status.compileErrors = CurrentCompileErrors(out string source);
                status.compileErrorsSource = source;
            }

            Scene active = SceneManager.GetActiveScene();
            status.activeScene = string.IsNullOrEmpty(active.path) ? active.name : active.path;
            for (int i = 0; i < SceneManager.sceneCount; i++)
            {
                Scene scene = SceneManager.GetSceneAt(i);
                string name = string.IsNullOrEmpty(scene.path) ? "(untitled) " + scene.name : scene.path;
                status.openScenes.Add(name);
                if (scene.isDirty)
                {
                    status.dirtyScenes.Add(name);
                }
            }

            try
            {
                PlayModeWindow.GetRenderingResolution(out uint width, out uint height);
                status.gameViewWidth = (int) width;
                status.gameViewHeight = (int) height;
            }
            catch (Exception)
            {
                // No Game view open.
            }

            return status;
        }

        private static void UpdateIdleLabel()
        {
            if (Current != null)
            {
                return;
            }

            int queued = SafeCount(Inbox);
            string label;
            if (_waiting == "busy-human-playing" && queued > 0)
            {
                label = $"waiting: human is playing ({queued} queued)";
            }
            else if (_waiting == "editor-busy" && queued > 0)
            {
                label = "waiting: editor is compiling";
            }
            else
            {
                label = HumanPlaying ? "idle (you are playing)" : "idle";
            }

            SetLabel(label);
        }

        public static void SetLabel(string label)
        {
            if (label == _label)
            {
                return;
            }

            _label = label;
            if (Current != null)
            {
                Current.label = label;
            }

            LabelChanged?.Invoke();
        }

        // =============================================================================================================
        // Compiler messages
        // =============================================================================================================

        public static CompileStore LoadCompileStore()
        {
            return Load<CompileStore>(CompileFile) ?? new CompileStore();
        }

        /// <summary>A domain reload only follows a compile without errors: errors stored before it are gone.</summary>
        private static void ClearStaleCompileErrors()
        {
            if (EditorUtility.scriptCompilationFailed)
            {
                return;
            }

            CompileStore store = LoadCompileStore();
            int removed = 0;
            foreach (AssemblyMessages entry in store.assemblies)
            {
                removed += entry.messages.RemoveAll(m => m.type == "error");
            }

            if (removed > 0)
            {
                WriteJson(CompileFile, store);
            }
        }

        private static void OnCompilationStarted(object context)
        {
            CompileStore store = LoadCompileStore();
            store.starts++;
            store.lastStartedUtc = Now();
            WriteJson(CompileFile, store);
            if (Current != null)
            {
                SetLabel($"{Current.request.command}: compiling scripts");
            }
        }

        private static void OnAssemblyCompiled(string assemblyPath, CompilerMessage[] messages)
        {
            CompileStore store = LoadCompileStore();
            string name = Path.GetFileNameWithoutExtension(assemblyPath);
            store.assemblies.RemoveAll(a => a.assembly == name);
            var entry = new AssemblyMessages { assembly = name, finishedUtc = Now() };
            foreach (CompilerMessage m in messages)
            {
                entry.messages.Add(new CompileMessageData
                {
                    type = m.type == CompilerMessageType.Error ? "error" : m.type == CompilerMessageType.Warning ? "warning" : "info",
                    file = m.file,
                    line = m.line,
                    column = m.column,
                    message = m.message,
                    assembly = name,
                });
            }

            store.assemblies.Add(entry);
            WriteJson(CompileFile, store);
        }

        private static void OnCompilationFinished(object context)
        {
            CompileStore store = LoadCompileStore();
            store.lastFinishedUtc = Now();
            WriteJson(CompileFile, store);
            int errors = store.assemblies.Sum(a => a.messages.Count(m => m.type == "error"));
            Log($"compilation finished: {errors} errors in the latest messages");
        }

        /// <summary>The errors that keep the project from compiling now, from the bridge's own capture or the editor log.</summary>
        public static List<CompileMessageData> CurrentCompileErrors(out string source)
        {
            source = "bridge";
            if (!EditorUtility.scriptCompilationFailed)
            {
                // Stored errors are stale: an unchanged or reverted assembly can come from the build cache without a
                // compile callback, so only the editor's own flag says whether errors are left.
                return new List<CompileMessageData>();
            }

            var errors = LoadCompileStore().assemblies.SelectMany(a => a.messages).Where(m => m.type == "error").ToList();
            if (errors.Count > 0)
            {
                return errors;
            }

            source = "Editor.log";
            return ErrorsFromEditorLog();
        }

        private static List<CompileMessageData> ErrorsFromEditorLog()
        {
            var list = new List<CompileMessageData>();
            try
            {
                string home = Environment.GetFolderPath(Environment.SpecialFolder.Personal);
                // macOS keeps the log in ~/Library/Logs/Unity, Linux in ~/.config/unity3d.
                string path = Application.platform == RuntimePlatform.LinuxEditor
                    ? Path.Combine(home, ".config/unity3d/Editor.log")
                    : Path.Combine(home, "Library/Logs/Unity/Editor.log");
                if (!File.Exists(path))
                {
                    return list;
                }

                string text;
                using (var stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
                {
                    long start = Math.Max(0, stream.Length - 2 * 1024 * 1024);
                    stream.Seek(start, SeekOrigin.Begin);
                    using (var reader = new StreamReader(stream))
                    {
                        text = reader.ReadToEnd();
                    }
                }

                var regex = new Regex(@"^(?<file>[^\s(][^(\r\n]*)\((?<line>\d+),(?<col>\d+)\): error (?<msg>[^\r\n]*)", RegexOptions.Multiline);
                var seen = new HashSet<string>();
                foreach (Match match in regex.Matches(text))
                {
                    if (seen.Add(match.Value))
                    {
                        list.Add(new CompileMessageData
                        {
                            type = "error",
                            file = match.Groups["file"].Value,
                            line = int.Parse(match.Groups["line"].Value),
                            column = int.Parse(match.Groups["col"].Value),
                            message = match.Value,
                        });
                    }
                }
            }
            catch (Exception)
            {
                // Best effort only.
            }

            return list.Skip(Math.Max(0, list.Count - 50)).ToList();
        }

        // =============================================================================================================
        // Logs
        // =============================================================================================================

        private static void OnLog(string message, string stack, LogType type)
        {
            if (message != null && message.StartsWith("[AgentBridge]", StringComparison.Ordinal))
            {
                return;
            }

            string line = type == LogType.Log ? message : $"[{type}] {message}";
            if (type == LogType.Exception || type == LogType.Error || type == LogType.Assert)
            {
                string firstFrames = string.Join(" | ", (stack ?? "").Split('\n').Where(s => s.Trim().Length > 0).Take(3));
                if (firstFrames.Length > 0)
                {
                    line += " @ " + firstFrames;
                }
            }

            lock (LogLock)
            {
                PendingLogs.Add((type == LogType.Exception ? "X" : type == LogType.Error || type == LogType.Assert ? "E" : "L") + line);
            }
        }

        private static void DrainLogs()
        {
            List<string> drained;
            lock (LogLock)
            {
                if (PendingLogs.Count == 0)
                {
                    return;
                }

                drained = new List<string>(PendingLogs);
                PendingLogs.Clear();
            }

            if (Current == null)
            {
                return;
            }

            foreach (string tagged in drained)
            {
                char tag = tagged[0];
                string line = tagged.Substring(1);
                if (tag == 'X')
                {
                    Current.exceptionLogs++;
                }
                else if (tag == 'E')
                {
                    Current.errorLogs++;
                }

                Current.logs.Add(line.Length > 2000 ? line.Substring(0, 2000) + " ..." : line);
                Current.lastLog = line;
            }

            if (Current.logs.Count > MaxLogLines)
            {
                Current.logs.RemoveRange(0, Current.logs.Count - MaxLogLines);
                Current.notes.Remove("log trimmed to the last lines");
                Current.notes.Add("log trimmed to the last lines");
            }

            MarkDirty();
        }

        /// <summary>Appends a line to AgentBridge/bridge.log.</summary>
        public static void Log(string line, bool console = false)
        {
            if (console)
            {
                Debug.Log("[AgentBridge] " + line);
            }

            try
            {
                File.AppendAllText(LogFile, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss.fff} {line}\n", NoBom);
            }
            catch (Exception)
            {
                // A log write must never break a command.
            }
        }

        private static void OnBeforeReload()
        {
            SessionState.SetString(ReloadStartKey, DateTime.UtcNow.Ticks.ToString(CultureInfo.InvariantCulture));
            DrainLogs();
            if (Current != null)
            {
                SaveCurrent();
            }
        }

        private static bool OnWantsToQuit()
        {
            Log("the editor was asked to quit (" + (Current != null ? "while running " + Current.request.command : "bridge idle") + ")");
            return true;
        }

        // =============================================================================================================
        // Files
        // =============================================================================================================

        public static void MarkDirty()
        {
            _dirty = true;
        }

        public static void SaveCurrent()
        {
            _dirty = false;
            _nextSave = EditorApplication.timeSinceStartup + 0.5;
            if (Current != null)
            {
                WriteJson(CurrentFile, Current);
            }
        }

        public static void WriteJson(string path, object value)
        {
            string tmp = path + ".tmp";
            File.WriteAllText(tmp, JsonUtility.ToJson(value, true), NoBom);
            if (File.Exists(path))
            {
                File.Replace(tmp, path, null);
            }
            else
            {
                File.Move(tmp, path);
            }
        }

        private static T Load<T>(string path) where T : class
        {
            try
            {
                return File.Exists(path) ? JsonUtility.FromJson<T>(File.ReadAllText(path)) : null;
            }
            catch (Exception e)
            {
                Log($"could not read {path}: {e.Message}");
                return null;
            }
        }

        public static void TryDelete(string path)
        {
            try
            {
                if (File.Exists(path))
                {
                    File.Delete(path);
                }
            }
            catch (Exception)
            {
                // Next tick tries again.
            }
        }

        private static int SafeCount(string dir)
        {
            try
            {
                return Directory.GetFiles(dir, "*.json").Length;
            }
            catch (Exception)
            {
                return 0;
            }
        }

        private static void PruneOutbox()
        {
            DateTime limit = DateTime.UtcNow.AddDays(-2);
            foreach (string dir in new[] { Outbox, ResultsDir })
            {
                foreach (string file in Directory.GetFiles(dir))
                {
                    if (File.GetLastWriteTimeUtc(file) < limit)
                    {
                        TryDelete(file);
                    }
                }
            }
        }

        public static string Now()
        {
            return DateTime.UtcNow.ToString("o", CultureInfo.InvariantCulture);
        }

        public static DateTime? ParseUtc(string value)
        {
            if (string.IsNullOrEmpty(value))
            {
                return null;
            }

            return DateTime.TryParse(value, CultureInfo.InvariantCulture, DateTimeStyles.RoundtripKind, out DateTime parsed)
                ? parsed.ToUniversalTime()
                : (DateTime?) null;
        }

        public static double SecondsSince(string utc)
        {
            DateTime? parsed = ParseUtc(utc);
            return parsed.HasValue ? (DateTime.UtcNow - parsed.Value).TotalSeconds : double.MaxValue;
        }

        private static string Describe(BridgeRequest r)
        {
            var parts = new List<string> { r.command };
            void Add(string key, string value)
            {
                if (!string.IsNullOrEmpty(value))
                {
                    parts.Add($"{key}={value}");
                }
            }

            Add("mode", r.mode);
            Add("filter", r.filter);
            Add("test", r.test);
            Add("assembly", r.assembly);
            Add("op", r.op);
            Add("label", r.label);
            Add("method", r.method);
            Add("arg", r.arg);
            Add("path", r.path);
            Add("scene", r.scene);
            if (r.width > 0)
            {
                parts.Add($"size={r.width}x{r.height}");
            }

            if (r.force)
            {
                parts.Add("force");
            }

            if (r.env != null && r.env.Length > 0)
            {
                parts.Add("env=" + string.Join(",", r.env));
            }

            if (!string.IsNullOrEmpty(r.client))
            {
                parts.Add("client=" + r.client);
            }

            return string.Join(" ", parts);
        }
    }
}
