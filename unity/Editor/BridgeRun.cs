// Agent-Unity Bridge. The run and kit commands: code and checks that need no script in the project.
using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using UnityEditor;
using UnityEngine;

namespace AgentBridge
{
    /// <summary>
    /// run: the client compiles a C# snippet outside the editor (Unity's own compiler, about half a second) and sends
    /// the path of the DLL. The editor loads it into the running domain and calls it: no project compile, no domain
    /// reload, works in the middle of Play mode. A snippet with yield runs over many frames, so a whole scenario
    /// (tap, wait, capture) is one command.
    /// kit: the same toolbox without any code: state, dump, tap, wait, texts, clickables, timescale.
    /// </summary>
    internal static class BridgeRun
    {
        private static readonly Stack<IEnumerator> Routine = new Stack<IEnumerator>();
        private static double _resumeAt;
        private static Kit.Wait _wait;
        private static Func<bool> _until;
        private static bool _alive;

        public static void Start(RunningState s)
        {
            Reset();
            _alive = true;
            object value;
            try
            {
                value = s.request.command == "kit" ? StartKit(s) : StartSnippet(s);
            }
            catch (TargetInvocationException e)
            {
                Fail(s, e.InnerException ?? e);
                return;
            }
            catch (Exception e)
            {
                Fail(s, e);
                return;
            }

            if (value is IEnumerator routine)
            {
                Routine.Push(routine);
                BridgeCommands.SetPhase(s, "running", Label(s));
                return;
            }

            Done(s, value);
        }

        public static void Tick(RunningState s)
        {
            if (!_alive)
            {
                // The statics are gone: a domain reload happened under the routine (compile, or Play mode entry).
                Bridge.Finish("interrupted", "a domain reload (script compile or Play mode entry or exit) ended this command; enter Play first, then send it again");
                return;
            }

            if (Routine.Count == 0)
            {
                return;
            }

            double limit = s.request.timeoutSeconds > 5 ? s.request.timeoutSeconds - 2 : 600;
            if (Bridge.SecondsSince(s.startedUtc) > limit)
            {
                string waiting = _wait != null ? " while waiting for " + (_wait.What ?? "a condition") : "";
                Finish(s, "failed", $"timeout after {limit:0} s{waiting}");
                return;
            }

            try
            {
                Step();
            }
            catch (Exception e)
            {
                Fail(s, e);
                return;
            }

            if (Routine.Count == 0)
            {
                Done(s, null);
            }
        }

        /// <summary>Advances the routine as far as it goes this tick.</summary>
        private static void Step()
        {
            double now = EditorApplication.timeSinceStartup;
            if (now < _resumeAt)
            {
                return;
            }

            if (_wait != null)
            {
                if (_wait.Started < 0)
                {
                    _wait.Started = now;
                }

                if (!_wait.Condition())
                {
                    if (now - _wait.Started > _wait.Timeout)
                    {
                        throw new TimeoutException($"waited {_wait.Timeout:0.#} s for {_wait.What ?? "a condition"} and it did not happen");
                    }

                    return;
                }

                _wait = null;
            }

            if (_until != null)
            {
                if (!_until())
                {
                    return;
                }

                _until = null;
            }

            // Run until the routine asks to wait; a guard keeps a snippet without real waits from freezing the editor.
            for (int guard = 0; guard < 10000 && Routine.Count > 0; guard++)
            {
                IEnumerator top = Routine.Peek();
                if (!top.MoveNext())
                {
                    Routine.Pop();
                    continue;
                }

                object yielded = top.Current;
                switch (yielded)
                {
                    case null:
                        return;
                    case IEnumerator nested:
                        Routine.Push(nested);
                        continue;
                    case Kit.Wait wait:
                        wait.Started = -1;
                        _wait = wait;
                        return;
                    case Func<bool> until:
                        _until = until;
                        return;
                    case float f:
                        _resumeAt = now + f;
                        return;
                    case double d:
                        _resumeAt = now + d;
                        return;
                    case int i:
                        _resumeAt = now + i;
                        return;
                    default:
                        // A Unity YieldInstruction (WaitForSeconds and so on) cannot be read here: treat it as one frame.
                        return;
                }
            }
        }

        private static object StartSnippet(RunningState s)
        {
            string path = s.request.path;
            if (string.IsNullOrEmpty(path) || !File.Exists(path))
            {
                throw new FileNotFoundException("run needs the path of a compiled snippet DLL (the client makes it): " + path);
            }

            Assembly assembly = Assembly.Load(File.ReadAllBytes(path));
            string entry = string.IsNullOrEmpty(s.request.method) ? "AebSnippet.Run" : s.request.method;
            int dot = entry.LastIndexOf('.');
            Type type = assembly.GetType(entry.Substring(0, dot), false)
                ?? throw new MissingMethodException("the snippet has no type " + entry.Substring(0, dot));
            MethodInfo method = type.GetMethods(BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Static)
                .FirstOrDefault(m => m.Name == entry.Substring(dot + 1) && m.GetParameters().Length <= 1)
                ?? throw new MissingMethodException("the snippet has no static " + entry + "() or " + entry + "(string)");
            object[] args = method.GetParameters().Length == 1 ? new object[] { s.request.arg } : Array.Empty<object>();
            return method.Invoke(null, args);
        }

        private static object StartKit(RunningState s)
        {
            string op = (s.request.op ?? "").ToLowerInvariant();
            string arg = s.request.arg;
            switch (op)
            {
                case "state":
                    return Kit.State(arg == "all");
                case "dump":
                    return Kit.Dump(arg, s.request.depth > 0 ? s.request.depth : 6);
                case "texts":
                    return string.Join("\n", Kit.Texts().Select(t => $"{t.path}: {t.text.Replace("\n", " ")}"));
                case "clickables":
                    return string.Join("\n", Kit.Clickables().Select(c => $"{c.path}{(string.IsNullOrEmpty(c.text) ? "" : $" \"{c.text}\"")}{(c.interactable ? "" : " (disabled)")}"));
                case "tap":
                    return Kit.Tap(arg);
                case "active":
                    return Kit.Active(arg) ? "true" : "false";
                case "timescale":
                    return Kit.TimeScale(float.Parse(arg, System.Globalization.CultureInfo.InvariantCulture));
                case "wait":
                    return WaitFor(arg, s.request.timeoutSeconds > 5 ? s.request.timeoutSeconds - 3 : 30);
                default:
                    throw new ArgumentException($"unknown kit operation '{op}' (state, dump, texts, clickables, tap, active, timescale, wait)");
            }
        }

        private static IEnumerator WaitFor(string condition, double timeout)
        {
            Func<bool> check = Kit.Condition(condition);
            double started = EditorApplication.timeSinceStartup;
            yield return Kit.Until(check, timeout, condition);
            Kit.Result($"{condition} after {EditorApplication.timeSinceStartup - started:0.0} s");
        }

        private static string Label(RunningState s)
        {
            return s.request.command == "kit" ? $"kit {s.request.op} {s.request.arg}" : "run: " + Path.GetFileNameWithoutExtension(s.request.label ?? s.request.path ?? "snippet");
        }

        private static void Done(RunningState s, object value)
        {
            if (Kit.HasResult)
            {
                value = Kit.ResultValue;
            }

            s.returnValue = value?.ToString();
            string name = s.request.command == "kit" ? "kit " + s.request.op : "run";
            if (s.exceptionLogs > 0)
            {
                Finish(s, "failed", $"{name} finished, but the game logged {s.exceptionLogs} exception(s); see logs");
            }
            else
            {
                Finish(s, "ok", $"{name} done{(s.errorLogs > 0 ? $", {s.errorLogs} error log(s)" : "")}");
            }
        }

        private static void Fail(RunningState s, Exception e)
        {
            // A timeout or a missing tap target explains itself; a stack trace would only bury the message.
            bool plain = e is TimeoutException || e is InvalidOperationException;
            s.exception = plain ? null : e.ToString();
            if (Kit.HasResult)
            {
                s.returnValue = Kit.ResultValue?.ToString();
            }

            Finish(s, "failed", plain ? e.Message : e.GetType().Name + ": " + e.Message.Split('\n')[0]);
        }

        private static void Finish(RunningState s, string status, string message)
        {
            if (Kit.Lines.Count > 0)
            {
                s.logs.AddRange(Kit.Lines);
            }

            Reset();
            _alive = true;
            Bridge.Finish(status, message);
        }

        private static void Reset()
        {
            Routine.Clear();
            _resumeAt = 0;
            _wait = null;
            _until = null;
            Kit.ResultValue = null;
            Kit.HasResult = false;
            Kit.Lines.Clear();
        }
    }
}
