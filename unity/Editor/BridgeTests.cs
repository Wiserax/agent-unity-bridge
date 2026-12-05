// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using UnityEditor;
using UnityEditor.TestTools.TestRunner.Api;
using UnityEngine;

namespace AgentBridge
{
    /// <summary>
    /// run-tests: EditMode or PlayMode tests through <see cref="TestRunnerApi"/> inside this editor (PlayMode in the
    /// visible Game view). The callbacks are registered again after every domain reload; progress and the final
    /// summary go into the running state, so the result survives the Play mode reloads.
    /// </summary>
    internal static class BridgeTests
    {
        private static Callbacks _callbacks;

        public static void Register()
        {
            _callbacks = new Callbacks();
            TestRunnerApi.RegisterTestCallback(_callbacks);
        }

        public static void Start(RunningState s)
        {
            BridgeRequest r = s.request;
            TestMode mode;
            if (string.Equals(r.mode, "EditMode", StringComparison.OrdinalIgnoreCase))
            {
                mode = TestMode.EditMode;
            }
            else if (string.Equals(r.mode, "PlayMode", StringComparison.OrdinalIgnoreCase))
            {
                mode = TestMode.PlayMode;
            }
            else
            {
                Bridge.Finish("error", "run-tests needs the mode EditMode or PlayMode");
                return;
            }

            if (EditorApplication.isPlaying)
            {
                Bridge.Finish("blocked", "the editor is in Play mode; run `unity-bridge stop` first");
                return;
            }

            if (EditorUtility.scriptCompilationFailed)
            {
                Bridge.Finish("failed", "the project has compile errors; fix them and run `unity-bridge refresh` first");
                return;
            }

            if (BridgeCommands.BlockOnDirtyScenes(s))
            {
                return;
            }

            List<ExitGuard.Finding> exits = ExitGuard.ScanTestAssemblies();
            ExitGuard.Finding unguarded = exits.FirstOrDefault(f => !f.Guarded);
            if (unguarded != null && !r.force)
            {
                Bridge.Finish("blocked", "refused: test code calls EditorApplication.Exit, which would quit the open editor: " + unguarded.Chain);
                return;
            }

            ApplyEnv(s);
            s.tests = new TestSummary { mode = mode.ToString() };
            if (mode == TestMode.PlayMode)
            {
                Bridge.BeginBridgePlay(r.hideDebugConsole, r.client);
            }

            var filter = new Filter
            {
                testMode = mode,
                groupNames = string.IsNullOrEmpty(r.filter) ? null : new[] { r.filter },
                testNames = string.IsNullOrEmpty(r.test) ? null : new[] { r.test },
                assemblyNames = string.IsNullOrEmpty(r.assembly) ? null : new[] { r.assembly },
                categoryNames = string.IsNullOrEmpty(r.category) ? null : new[] { r.category },
            };

            BridgeCommands.SetPhase(s, "running", $"running {mode} tests: starting");
            var api = ScriptableObject.CreateInstance<TestRunnerApi>();
            s.testGuid = api.Execute(new ExecutionSettings(filter));
            Bridge.SaveCurrent();
        }

        public static void Tick(RunningState s)
        {
            if (!s.runFinished)
            {
                int timeout = s.request.timeoutSeconds > 0 ? s.request.timeoutSeconds : 3600;
                double elapsed = Bridge.SecondsSince(s.startedUtc);
                if (elapsed > timeout && !s.cancelRequested)
                {
                    s.cancelRequested = true;
                    bool cancelled = TestRunnerApi.CancelTestRun(s.testGuid);
                    s.notes.Add($"timeout after {timeout} s: test run cancel {(cancelled ? "requested" : "failed")}");
                    Bridge.SaveCurrent();
                }
                else if (elapsed > timeout + 120)
                {
                    Cleanup(s);
                    Bridge.Finish("error", "the test run did not finish, even after a cancel");
                    return;
                }

                UpdateLabel(s, elapsed);
                return;
            }

            if (EditorApplication.isPlaying || EditorApplication.isPlayingOrWillChangePlaymode || EditorApplication.isCompiling)
            {
                Bridge.SetLabel($"{s.tests.mode} tests finished: leaving Play mode");
                return;
            }

            Cleanup(s);
            TestSummary t = s.tests;
            string counts = $"{t.passed} passed, {t.failed} failed, {t.skipped} skipped" +
                (t.inconclusive > 0 ? $", {t.inconclusive} inconclusive" : "") + $" of {t.total} in {t.seconds:0.0} s";
            if (!string.IsNullOrEmpty(t.error))
            {
                Bridge.Finish("error", "test run error: " + t.error);
            }
            else if (t.failed > 0 || t.total == 0)
            {
                Bridge.Finish("failed", t.total == 0 ? "no tests matched" : counts);
            }
            else
            {
                Bridge.Finish("ok", counts);
            }
        }

        private static void UpdateLabel(RunningState s, double elapsed)
        {
            string mode = s.tests?.mode ?? s.request.mode;
            string progress = s.testsTotal > 0 ? $" {s.testsDone}/{s.testsTotal}" : "";
            string failed = s.testsFailed > 0 ? $", {s.testsFailed} failed" : "";
            string last = s.lastLog ?? "";
            if (last.Length > 70)
            {
                last = last.Substring(0, 70) + "...";
            }

            string current = string.IsNullOrEmpty(s.currentTest) ? "" : " " + s.currentTest;
            Bridge.SetLabel($"running {mode} tests{progress}{failed}{current}, {elapsed:0} s{(last.Length > 0 ? " | " + last.Split('\n')[0] : "")}");
        }

        private static void Cleanup(RunningState s)
        {
            RestoreEnv(s);
            Bridge.EndBridgePlay();
        }

        // =============================================================================================================
        // Environment variables for a run (for example QA_VISIBLE=1 for a play-through a person can follow)
        // =============================================================================================================

        private static void ApplyEnv(RunningState s)
        {
            if (s.request.env == null)
            {
                return;
            }

            foreach (string pair in s.request.env)
            {
                int eq = pair.IndexOf('=');
                if (eq <= 0)
                {
                    continue;
                }

                string key = pair.Substring(0, eq);
                string old = Environment.GetEnvironmentVariable(key);
                s.envKeys.Add(key);
                s.envOld.Add(old ?? "");
                s.envHadOld.Add(old != null);
                Environment.SetEnvironmentVariable(key, pair.Substring(eq + 1));
                s.notes.Add($"environment {key}={pair.Substring(eq + 1)} for this run");
            }
        }

        private static void RestoreEnv(RunningState s)
        {
            for (int i = 0; i < s.envKeys.Count; i++)
            {
                Environment.SetEnvironmentVariable(s.envKeys[i], s.envHadOld[i] ? s.envOld[i] : null);
            }

            s.envKeys.Clear();
            s.envOld.Clear();
            s.envHadOld.Clear();
        }

        // =============================================================================================================
        // Results
        // =============================================================================================================

        private static void Summarize(RunningState s, ITestResultAdaptor result)
        {
            TestSummary t = s.tests ?? new TestSummary();
            t.passed = t.failed = t.skipped = t.inconclusive = 0;
            t.failures.Clear();
            var all = new List<string>();
            foreach (ITestResultAdaptor leaf in Leaves(result))
            {
                switch (leaf.TestStatus)
                {
                    case TestStatus.Passed:
                        t.passed++;
                        break;
                    case TestStatus.Failed:
                        t.failed++;
                        t.failures.Add(new FailureData
                        {
                            name = leaf.FullName,
                            message = Trim(leaf.Message, 4000),
                            stack = Trim(string.Join("\n", (leaf.StackTrace ?? "").Split('\n').Take(12)), 3000),
                            seconds = Math.Round(leaf.Duration, 2),
                        });
                        break;
                    case TestStatus.Skipped:
                        t.skipped++;
                        break;
                    default:
                        t.inconclusive++;
                        break;
                }

                all.Add($"{leaf.TestStatus,-12} {leaf.Duration,8:0.00}s  {leaf.FullName}");
            }

            t.total = t.passed + t.failed + t.skipped + t.inconclusive;
            t.seconds = Math.Round(result.Duration, 1);
            t.resultState = result.ResultState;

            string stem = $"{s.request.id}-{t.mode}";
            t.resultsFile = Path.Combine(Bridge.ResultsDir, stem + ".txt");
            t.xmlFile = Path.Combine(Bridge.ResultsDir, stem + ".xml");
            try
            {
                var text = new List<string>
                {
                    $"{t.mode} tests, {DateTime.Now:yyyy-MM-dd HH:mm:ss}: {t.passed} passed, {t.failed} failed, {t.skipped} skipped, {t.inconclusive} inconclusive, {t.total} total, {t.seconds} s",
                    $"filter: {s.request.filter ?? "-"}, test: {s.request.test ?? "-"}, assembly: {s.request.assembly ?? "-"}",
                    "",
                };
                text.AddRange(all);
                foreach (FailureData f in t.failures)
                {
                    text.Add("");
                    text.Add("FAILED " + f.name);
                    text.Add(f.message);
                    text.Add(f.stack);
                }

                File.WriteAllLines(t.resultsFile, text);
                TestRunnerApi.SaveResultToFile(result, t.xmlFile);
            }
            catch (Exception e)
            {
                s.notes.Add("could not write the results files: " + e.Message);
            }

            s.tests = t;
        }

        private static IEnumerable<ITestResultAdaptor> Leaves(ITestResultAdaptor node)
        {
            if (!node.HasChildren)
            {
                if (!node.Test.IsSuite)
                {
                    yield return node;
                }

                yield break;
            }

            foreach (ITestResultAdaptor child in node.Children)
            {
                foreach (ITestResultAdaptor leaf in Leaves(child))
                {
                    yield return leaf;
                }
            }
        }

        private static string Trim(string text, int max)
        {
            text ??= "";
            return text.Length > max ? text.Substring(0, max) + " ..." : text;
        }

        private static RunningState Active()
        {
            RunningState s = Bridge.Current;
            return s != null && s.request.command == "run-tests" && !s.runFinished ? s : null;
        }

        private sealed class Callbacks : IErrorCallbacks
        {
            public void RunStarted(ITestAdaptor testsToRun)
            {
                RunningState s = Active();
                if (s == null)
                {
                    return;
                }

                s.testsTotal = testsToRun.TestCaseCount;
                Bridge.SaveCurrent();
            }

            public void RunFinished(ITestResultAdaptor result)
            {
                RunningState s = Active();
                if (s == null)
                {
                    return;
                }

                Summarize(s, result);
                s.runFinished = true;
                Bridge.SaveCurrent();
            }

            public void TestStarted(ITestAdaptor test)
            {
                RunningState s = Active();
                if (s == null || test.IsSuite)
                {
                    return;
                }

                s.currentTest = test.Name;
                Bridge.MarkDirty();
            }

            public void TestFinished(ITestResultAdaptor result)
            {
                RunningState s = Active();
                if (s == null || result.HasChildren || result.Test.IsSuite)
                {
                    return;
                }

                s.testsDone++;
                if (result.TestStatus == TestStatus.Failed)
                {
                    s.testsFailed++;
                }

                Bridge.MarkDirty();
            }

            public void OnError(string message)
            {
                RunningState s = Active();
                if (s == null)
                {
                    return;
                }

                s.tests.error = message;
                s.runFinished = true;
                Bridge.SaveCurrent();
            }
        }
    }
}
