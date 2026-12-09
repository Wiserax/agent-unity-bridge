// Agent-Unity Bridge. The console command: the editor's Console window as compact text for an agent.
using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Reflection;
using System.Text;
using UnityEditor;
using UnityEngine;

namespace AgentBridge
{
    /// <summary>
    /// Reads the entries of the editor's Console window (internal LogEntries, by reflection): what a person would see
    /// there, compile errors included, since the last clear. Equal entries are counted once, stack traces are cut
    /// to the frame that matters, and the bridge's own lines are left out. Answered at once like status, so it
    /// works while another command runs and right after a failed compile.
    /// </summary>
    internal static class BridgeConsole
    {
        public const string MarkPrefix = "[AgentBridge] mark: ";

        private const BindingFlags Static = BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic;
        private const BindingFlags Instance = BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic;

        // ConsoleWindow.ConsoleFlags: the Console window's own toggles, which also filter what LogEntries returns.
        private const int FlagCollapse = 1;
        private const int FlagLogLevels = 128 | 256 | 512;

        private static readonly Type EntriesType = typeof(EditorApplication).Assembly.GetType("UnityEditor.LogEntries");
        private static readonly Type EntryType = typeof(EditorApplication).Assembly.GetType("UnityEditor.LogEntry");

        // LogMessageFlags bits, read by name from this Unity version, with the Unity 6 values as fallback.
        private static readonly int BitError = Bit("kError", 1);
        private static readonly int BitAssert = Bit("kAssert", 2);
        private static readonly int BitFatal = Bit("kFatal", 16);
        private static readonly int BitAssetImportError = Bit("kAssetImportError", 64);
        private static readonly int BitAssetImportWarning = Bit("kAssetImportWarning", 128);
        private static readonly int BitScriptingError = Bit("kScriptingError", 256);
        private static readonly int BitScriptingWarning = Bit("kScriptingWarning", 512);
        private static readonly int BitCompileError = Bit("kScriptCompileError", 2048);
        private static readonly int BitCompileWarning = Bit("kScriptCompileWarning", 4096);
        private static readonly int BitException = Bit("kScriptingException", 131072);
        private static readonly int BitScriptingAssertion = Bit("kScriptingAssertion", 2097152);

        public static readonly string[] AllTypes = { "compile", "exception", "error", "assert", "warning", "log" };

        private sealed class Entry
        {
            public string Type;
            public string Body;
            public string Stack;
            public string File;
            public int Line;
            public string Time;
            public bool Bridge;
            public string Mark;
        }

        private sealed class Group
        {
            public Entry First;
            public Entry Last;
            public int Count;
            public int LastIndex;
        }

        private static int Bit(string name, int fallback)
        {
            try
            {
                Type flags = typeof(EditorApplication).Assembly.GetType("UnityEditor.LogMessageFlags");
                if (flags != null && Enum.IsDefined(flags, name))
                {
                    return Convert.ToInt32(Enum.Parse(flags, name));
                }
            }
            catch (Exception)
            {
                // Fallback below.
            }

            return fallback;
        }

        public static string TypeOf(int mode)
        {
            if ((mode & BitCompileError) != 0)
            {
                return "compile";
            }

            if ((mode & BitException) != 0)
            {
                return "exception";
            }

            if ((mode & (BitAssert | BitScriptingAssertion)) != 0)
            {
                return "assert";
            }

            if ((mode & (BitError | BitFatal | BitAssetImportError | BitScriptingError)) != 0)
            {
                return "error";
            }

            if ((mode & (BitCompileWarning | BitAssetImportWarning | BitScriptingWarning)) != 0)
            {
                return "warning";
            }

            return "log";
        }

        /// <summary>The console command, answered at once.</summary>
        public static void Handle(RunningState s)
        {
            string status = Build(s, out string message);
            Bridge.WriteResultNow(s, status, message);
        }

        /// <summary>Compact text for snippets: <c>Kit.Console("error,warning", 20)</c>.</summary>
        public static string Text(string types, int tail, string since, string grep, bool full)
        {
            var s = new RunningState
            {
                request = new BridgeRequest { command = "console", types = types, tail = tail, since = since, grep = grep, full = full },
            };
            string status = Build(s, out string message);
            if (status != "ok")
            {
                throw new InvalidOperationException(message);
            }

            return message + (string.IsNullOrEmpty(s.returnValue) ? "" : "\n" + s.returnValue);
        }

        /// <summary>Fills the state's text, entries and notes; returns the status and the one-line message.</summary>
        private static string Build(RunningState s, out string message)
        {
            BridgeRequest r = s.request;
            if (EntriesType == null || EntryType == null)
            {
                message = "this Unity version has no UnityEditor.LogEntries; the console cannot be read";
                return "error";
            }

            if (!string.IsNullOrEmpty(r.mark))
            {
                Debug.Log(MarkPrefix + r.mark);
                message = $"marker '{r.mark}' added to the console; later: unity-bridge console --since {Quote(r.mark)}";
                return "ok";
            }

            HashSet<string> wanted;
            try
            {
                wanted = ParseTypes(r.types);
            }
            catch (ArgumentException e)
            {
                message = e.Message;
                return "error";
            }

            List<Entry> entries = ReadAll(out string problem);
            if (problem != null)
            {
                message = "could not read the console: " + problem;
                return "error";
            }

            int start = 0;
            string sinceText = "";
            if (!string.IsNullOrEmpty(r.since))
            {
                start = SinceIndex(entries, r.since, out sinceText, out string sinceProblem);
                if (sinceProblem != null)
                {
                    s.notes.Add(sinceProblem);
                }
            }

            var counts = new Dictionary<string, int>();
            foreach (Entry e in entries.Skip(start).Where(e => !e.Bridge))
            {
                counts[e.Type] = counts.TryGetValue(e.Type, out int n) ? n + 1 : 1;
            }

            var groups = new List<Group>();
            var byKey = new Dictionary<string, Group>();
            for (int i = start; i < entries.Count; i++)
            {
                Entry e = entries[i];
                if (e.Bridge || !wanted.Contains(e.Type))
                {
                    continue;
                }

                if (!string.IsNullOrEmpty(r.grep) && (e.Body + "\n" + e.File).IndexOf(r.grep, StringComparison.OrdinalIgnoreCase) < 0)
                {
                    continue;
                }

                string key = e.Type + "\n" + e.Body;
                if (!byKey.TryGetValue(key, out Group g))
                {
                    g = new Group { First = e };
                    byKey[key] = g;
                    groups.Add(g);
                }

                g.Count++;
                g.Last = e;
                g.LastIndex = i;
            }

            int tail = r.tail > 0 ? r.tail : 30;
            List<Group> shown = groups.OrderBy(g => g.LastIndex).ToList();
            int hidden = Math.Max(0, shown.Count - tail);
            shown = shown.Skip(hidden).ToList();

            var text = new StringBuilder();
            if (hidden > 0)
            {
                text.AppendLine($"... {hidden} older group(s) not shown (--tail N for more)");
            }

            foreach (Group g in shown)
            {
                ConsoleEntryData data = ToData(g, r.full);
                s.console.Add(data);
                text.Append(Format(data, r.full));
            }

            if (r.clear)
            {
                Clear();
            }

            int matching = groups.Sum(g => g.Count);
            bool sinceUsed = !string.IsNullOrEmpty(r.since) && !sinceText.StartsWith("since the last clear", StringComparison.Ordinal);
            string summary = Summary(counts) + (sinceUsed ? " " + sinceText : " since the last clear");
            string what = string.IsNullOrWhiteSpace(r.types) ? "errors and warnings" : r.types.Trim();
            message = matching == 0
                ? $"{summary}; nothing matches ({what}{(string.IsNullOrEmpty(r.grep) ? "" : ", grep " + Quote(r.grep))})"
                : $"{summary}; showing {shown.Count} of {groups.Count} distinct ({matching} {(matching == 1 ? "entry" : "entries")}: {what}{(string.IsNullOrEmpty(r.grep) ? "" : ", grep " + Quote(r.grep))})";
            if (r.clear)
            {
                message += "; console cleared";
            }

            if (EditorUtility.scriptCompilationFailed && !wanted.Contains("compile"))
            {
                s.notes.Add("the project has compile errors; they are type compile (default types include them)");
            }

            s.returnValue = text.ToString().TrimEnd();
            return "ok";
        }

        /// <summary>(errors including exceptions, asserts and compile errors; warnings) in the console now, for status.</summary>
        public static (int errors, int warnings) Counts()
        {
            try
            {
                MethodInfo method = EntriesType?.GetMethod("GetCountsByType", Static);
                if (method == null)
                {
                    return (-1, -1);
                }

                var args = new object[] { 0, 0, 0 };
                method.Invoke(null, args);
                return ((int) args[0], (int) args[1]);
            }
            catch (Exception)
            {
                return (-1, -1);
            }
        }

        public static void Clear()
        {
            EntriesType?.GetMethod("Clear", Static)?.Invoke(null, null);
        }

        // =============================================================================================================
        // Reading
        // =============================================================================================================

        private static List<Entry> ReadAll(out string problem)
        {
            problem = null;
            var list = new List<Entry>();
            PropertyInfo flagsProperty = EntriesType.GetProperty("consoleFlags", Static);
            MethodInfo getFilter = EntriesType.GetMethod("GetFilteringText", Static);
            MethodInfo setFilter = EntriesType.GetMethod("SetFilteringText", Static);
            MethodInfo start = EntriesType.GetMethod("StartGettingEntries", Static);
            MethodInfo end = EntriesType.GetMethod("EndGettingEntries", Static);
            MethodInfo getEntry = EntriesType.GetMethod("GetEntryInternal", Static);
            MethodInfo getTime = EntriesType.GetMethod("GetEntryTimestampInternal", Static);
            FieldInfo messageField = EntryType.GetField("message", Instance);
            FieldInfo fileField = EntryType.GetField("file", Instance);
            FieldInfo lineField = EntryType.GetField("line", Instance);
            FieldInfo modeField = EntryType.GetField("mode", Instance);
            FieldInfo stackStartField = EntryType.GetField("callstackTextStartUTF16", Instance);
            if (start == null || end == null || getEntry == null || messageField == null || modeField == null)
            {
                problem = "the internal LogEntries API changed in this Unity version";
                return list;
            }

            // The Console window's toggles (collapse, hidden log levels, search text) filter what LogEntries returns:
            // switch them off while reading and put them back after.
            int savedFlags = -1;
            string savedFilter = null;
            try
            {
                if (flagsProperty != null)
                {
                    savedFlags = (int) flagsProperty.GetValue(null);
                    int wantedFlags = (savedFlags | FlagLogLevels) & ~FlagCollapse;
                    if (wantedFlags != savedFlags)
                    {
                        flagsProperty.SetValue(null, wantedFlags);
                    }
                    else
                    {
                        savedFlags = -1;
                    }
                }

                if (getFilter != null && setFilter != null)
                {
                    savedFilter = getFilter.Invoke(null, null) as string;
                    if (string.IsNullOrEmpty(savedFilter))
                    {
                        savedFilter = null;
                    }
                    else
                    {
                        setFilter.Invoke(null, new object[] { "" });
                    }
                }

                int count = (int) start.Invoke(null, null);
                object entry = Activator.CreateInstance(EntryType);
                for (int i = 0; i < count; i++)
                {
                    getEntry.Invoke(null, new object[] { i, entry });
                    string message = messageField.GetValue(entry) as string ?? "";
                    int mode = (int) modeField.GetValue(entry);
                    int stackStart = stackStartField != null ? (int) stackStartField.GetValue(entry) : -1;
                    string body = message;
                    string stack = "";
                    if (stackStart > 0 && stackStart <= message.Length)
                    {
                        body = message.Substring(0, stackStart);
                        stack = message.Substring(stackStart);
                    }

                    string time = null;
                    if (getTime != null)
                    {
                        var args = new object[] { i, null };
                        if ((bool) getTime.Invoke(null, args))
                        {
                            // "[HH:mm:ss] message...": only the stamp.
                            var stamp = System.Text.RegularExpressions.Regex.Match(args[1] as string ?? "", @"^\[(\d{1,2}:\d{2}:\d{2}(?:\.\d+)?)\]");
                            time = stamp.Success ? stamp.Groups[1].Value : null;
                        }
                    }

                    body = body.TrimEnd();
                    var e = new Entry
                    {
                        Type = TypeOf(mode),
                        Body = body,
                        Stack = stack.Trim(),
                        File = fileField?.GetValue(entry) as string ?? "",
                        Line = lineField != null ? (int) lineField.GetValue(entry) : 0,
                        Time = time,
                        Bridge = body.StartsWith("[AgentBridge]", StringComparison.Ordinal),
                    };
                    if (body.StartsWith(MarkPrefix, StringComparison.Ordinal))
                    {
                        e.Mark = body.Substring(MarkPrefix.Length).Trim();
                    }

                    list.Add(e);
                }
            }
            catch (Exception e)
            {
                problem = (e.InnerException ?? e).Message;
            }
            finally
            {
                try
                {
                    end.Invoke(null, null);
                }
                catch (Exception)
                {
                    // Nothing was started.
                }

                if (savedFilter != null)
                {
                    setFilter.Invoke(null, new object[] { savedFilter });
                }

                if (savedFlags >= 0)
                {
                    flagsProperty.SetValue(null, savedFlags);
                }
            }

            return list;
        }

        private static HashSet<string> ParseTypes(string text)
        {
            if (string.IsNullOrWhiteSpace(text))
            {
                return new HashSet<string> { "compile", "exception", "error", "assert", "warning" };
            }

            var set = new HashSet<string>();
            foreach (string raw in text.ToLowerInvariant().Split(new[] { ',', ' ', '|' }, StringSplitOptions.RemoveEmptyEntries))
            {
                switch (raw)
                {
                    case "all":
                        set.UnionWith(AllTypes);
                        break;
                    case "error":
                    case "errors":
                        // An error to an agent is anything red in the Console.
                        set.UnionWith(new[] { "compile", "exception", "error", "assert" });
                        break;
                    case "warning":
                    case "warnings":
                    case "warn":
                        set.Add("warning");
                        break;
                    case "log":
                    case "logs":
                    case "info":
                        set.Add("log");
                        break;
                    case "exception":
                    case "exceptions":
                        set.Add("exception");
                        break;
                    case "assert":
                    case "asserts":
                        set.Add("assert");
                        break;
                    case "compile":
                        set.Add("compile");
                        break;
                    default:
                        throw new ArgumentException($"unknown console type '{raw}' (error, warning, log, exception, assert, compile, all)");
                }
            }

            return set;
        }

        /// <summary>
        /// The first entry index after "since": a marker made by <c>console --mark NAME</c> (its last occurrence), a
        /// clock time (HH:MM or HH:MM:SS, today), or an age (90s, 5m, 2h).
        /// </summary>
        private static int SinceIndex(List<Entry> entries, string since, out string description, out string problem)
        {
            problem = null;
            since = since.Trim();
            DateTime? from = null;
            var age = System.Text.RegularExpressions.Regex.Match(since, @"^(\d+(?:\.\d+)?)\s*(s|sec|m|min|h)$", System.Text.RegularExpressions.RegexOptions.IgnoreCase);
            if (age.Success)
            {
                double amount = double.Parse(age.Groups[1].Value, CultureInfo.InvariantCulture);
                string unit = age.Groups[2].Value.ToLowerInvariant();
                double seconds = unit.StartsWith("h") ? amount * 3600 : unit.StartsWith("m") ? amount * 60 : amount;
                from = DateTime.Now.AddSeconds(-seconds);
            }
            else if (DateTime.TryParseExact(since, new[] { "H:mm", "H:mm:ss", "HH:mm", "HH:mm:ss" }, CultureInfo.InvariantCulture, DateTimeStyles.None, out DateTime clock))
            {
                from = DateTime.Today + clock.TimeOfDay;
                if (from > DateTime.Now.AddMinutes(1))
                {
                    from = from.Value.AddDays(-1);
                }
            }

            if (from.HasValue)
            {
                description = "since " + from.Value.ToString("HH:mm:ss", CultureInfo.InvariantCulture);
                for (int i = 0; i < entries.Count; i++)
                {
                    DateTime? at = EntryTime(entries[i].Time);
                    if (at.HasValue && at.Value >= from.Value.AddSeconds(-0.5))
                    {
                        return i;
                    }
                }

                if (entries.All(e => e.Time == null))
                {
                    problem = "the console has no timestamps here; --since TIME cannot filter (use --mark NAME, then --since NAME)";
                    return 0;
                }

                return entries.Count;
            }

            description = "since marker " + Quote(since);
            for (int i = entries.Count - 1; i >= 0; i--)
            {
                if (entries[i].Mark == since)
                {
                    return i + 1;
                }
            }

            problem = $"no marker {Quote(since)} in the console (cleared since, or never made with: unity-bridge console --mark NAME); showing everything since the last clear";
            description = "since the last clear";
            return 0;
        }

        private static DateTime? EntryTime(string time)
        {
            if (string.IsNullOrEmpty(time) || !DateTime.TryParseExact(time, new[] { "HH:mm:ss", "H:mm:ss", "HH:mm:ss.fff" }, CultureInfo.InvariantCulture, DateTimeStyles.None, out DateTime parsed))
            {
                return null;
            }

            DateTime at = DateTime.Today + parsed.TimeOfDay;
            return at > DateTime.Now.AddMinutes(1) ? at.AddDays(-1) : at;
        }

        // =============================================================================================================
        // Formatting
        // =============================================================================================================

        private static ConsoleEntryData ToData(Group g, bool full)
        {
            Entry e = g.Last;
            return new ConsoleEntryData
            {
                type = e.Type,
                message = e.Body,
                location = e.Type == "compile" ? "" : Location(e),
                stack = full ? e.Stack : "",
                file = e.File,
                line = e.Line,
                count = g.Count,
                time = e.Time ?? "",
            };
        }

        private static string Format(ConsoleEntryData d, bool full)
        {
            var sb = new StringBuilder();
            string count = d.count > 1 ? $" x{d.count}" : "";
            string time = string.IsNullOrEmpty(d.time) ? "" : " " + d.time;
            string[] lines = d.message.Replace("\r", "").Split('\n');
            string first = lines[0];
            if (!full && first.Length > 400)
            {
                first = first.Substring(0, 400) + " ...";
            }

            sb.Append($"[{d.type}{count}{time}] {first}\n");
            int extra = full ? lines.Length - 1 : Math.Min(lines.Length - 1, 3);
            for (int i = 1; i <= extra; i++)
            {
                string line = lines[i];
                if (line.Trim().Length == 0)
                {
                    continue;
                }

                sb.Append("    ").Append(!full && line.Length > 300 ? line.Substring(0, 300) + " ..." : line).Append('\n');
            }

            if (!full && lines.Length - 1 > extra)
            {
                sb.Append($"    ... {lines.Length - 1 - extra} more line(s) (--full)\n");
            }

            if (full && !string.IsNullOrEmpty(d.stack))
            {
                foreach (string frame in d.stack.Replace("\r", "").Split('\n').Where(f => f.Trim().Length > 0))
                {
                    sb.Append("      ").Append(frame.Trim()).Append('\n');
                }
            }
            else if (!string.IsNullOrEmpty(d.location))
            {
                sb.Append("    at ").Append(d.location).Append('\n');
            }

            return sb.ToString();
        }

        /// <summary>The frame that matters: the first one in game or plugin code (not Unity, not System), without parameter lists.</summary>
        private static string Location(Entry e)
        {
            string fallback = null;
            foreach (string raw in e.Stack.Replace("\r", "").Split('\n'))
            {
                string frame = raw.Trim();
                if (frame.Length == 0 || frame.StartsWith("Rethrow as", StringComparison.Ordinal))
                {
                    continue;
                }

                bool engine = frame.StartsWith("UnityEngine.", StringComparison.Ordinal) || frame.StartsWith("UnityEditor.", StringComparison.Ordinal) ||
                    frame.StartsWith("System.", StringComparison.Ordinal) || frame.StartsWith("Unity.", StringComparison.Ordinal);
                if (!engine)
                {
                    return CleanFrame(frame);
                }

                bool plumbing = frame.StartsWith("UnityEngine.Debug", StringComparison.Ordinal) || frame.StartsWith("UnityEngine.Logger", StringComparison.Ordinal) ||
                    frame.StartsWith("UnityEngine.StackTraceUtility", StringComparison.Ordinal);
                if (fallback == null && !plumbing)
                {
                    fallback = CleanFrame(frame);
                }
            }

            return fallback ?? (string.IsNullOrEmpty(e.File) ? "" : $"{e.File}:{e.Line}");
        }

        public static string CleanFrame(string frame)
        {
            string where = "";
            int at = frame.LastIndexOf(" (at ", StringComparison.Ordinal);
            if (at >= 0)
            {
                where = frame.Substring(at + 5).TrimEnd(')');
                frame = frame.Substring(0, at);
                if (where.StartsWith("<", StringComparison.Ordinal))
                {
                    where = "";
                }
            }

            int paren = frame.IndexOf(" (", StringComparison.Ordinal);
            if (paren < 0)
            {
                paren = frame.IndexOf('(');
            }

            if (paren > 0)
            {
                frame = frame.Substring(0, paren);
            }

            return where.Length > 0 ? $"{frame} ({where})" : frame;
        }

        private static string Summary(Dictionary<string, int> counts)
        {
            int Get(string type) => counts.TryGetValue(type, out int n) ? n : 0;
            int errors = Get("compile") + Get("exception") + Get("error") + Get("assert");
            var parts = new List<string> { $"{errors} error(s)" };
            if (Get("compile") > 0)
            {
                parts[0] += $" ({Get("compile")} compile)";
            }

            parts.Add($"{Get("warning")} warning(s)");
            parts.Add($"{Get("log")} log(s)");
            return string.Join(", ", parts);
        }

        private static string Quote(string text)
        {
            return text.Contains(" ") ? "\"" + text + "\"" : text;
        }
    }
}
