// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using System;
using System.Collections.Generic;

#pragma warning disable 0649 // Filled by JsonUtility.

namespace AgentBridge
{
    /// <summary>One command file in AgentBridge/inbox, written by the unity-bridge client.</summary>
    [Serializable]
    internal sealed class BridgeRequest
    {
        public string id;
        public string command;
        public string mode;
        public string filter;
        public string test;
        public string assembly;
        public string category;
        public string method;
        public string arg;
        public string path;
        public string scene;
        public int width;
        public int height;
        public bool force;
        public bool hideDebugConsole;
        public float settle = -1f;
        public string[] env;
        public int timeoutSeconds;
        public string createdUtc;
        public string client;
        public string op;
        public string label;
        public int depth;
        public bool fast;

        // console
        public string types;
        public int tail;
        public string since;
        public string grep;
        public bool full;
        public bool clear;
        public string mark;

        // screenshot from a camera, the Scene view or several angles
        public string camera;
        public bool sceneView;
        public string angles;
        public string target;
        public bool sheet;
        public bool isolate;
        public float simulate;

        // get, set, add-component, remove-component
        public string field;
        public string value;
        public bool save;
    }

    /// <summary>One group of equal console entries, as the console command reports it.</summary>
    [Serializable]
    internal sealed class ConsoleEntryData
    {
        public string type;
        public string message;
        public string location;
        public string stack;
        public string file;
        public int line;
        public int count;
        public string time;
    }

    [Serializable]
    internal sealed class CompileMessageData
    {
        public string type;
        public string file;
        public int line;
        public int column;
        public string message;
        public string assembly;
    }

    [Serializable]
    internal sealed class FailureData
    {
        public string name;
        public string message;
        public string stack;
        public double seconds;
    }

    [Serializable]
    internal sealed class TestSummary
    {
        public string mode;
        public int total;
        public int passed;
        public int failed;
        public int skipped;
        public int inconclusive;
        public double seconds;
        public string resultState;
        public string error;
        public string resultsFile;
        public string xmlFile;
        public List<FailureData> failures = new List<FailureData>();
    }

    [Serializable]
    internal sealed class EditorStatusData
    {
        public string bridgeLabel;
        public string bridgeVersion;
        public int pid;
        public string unityVersion;
        public string projectPath;
        public bool isCompiling;
        public bool isUpdating;
        public bool isPlaying;
        public bool isPaused;
        public bool focused;
        public bool compileFailed;
        public List<CompileMessageData> compileErrors = new List<CompileMessageData>();
        public string compileErrorsSource;
        public int queueLength;
        public string runningId;
        public string runningCommand;
        public bool bridgeStartedPlay;
        public bool humanPlaying;
        public string playOwner;
        public string playStartedUtc;
        public string lastClient;
        public string lastCommand;
        public string lastCommandUtc;
        public bool muted;
        public bool runInBackground;
        public string activeScene;
        public List<string> openScenes = new List<string>();
        public List<string> dirtyScenes = new List<string>();
        public int gameViewWidth;
        public int gameViewHeight;
        public int domainReloads;
        public double editorUptimeSeconds;
        public double lastReloadSeconds;
        public double reloadMedianSeconds;
        public string health;
        public string healthReason;
        public int consoleErrors;
        public int consoleWarnings;
        public string utc;
    }

    /// <summary>One result file in AgentBridge/outbox.</summary>
    [Serializable]
    internal sealed class BridgeResult
    {
        public string id;
        public string command;
        public string status;
        public string message;
        public string receivedUtc;
        public string startedUtc;
        public string finishedUtc;
        public double queuedSeconds;
        public double seconds;
        public bool compiled;
        public int compileErrorCount;
        public int compileWarningCount;
        public List<CompileMessageData> compileMessages = new List<CompileMessageData>();
        public TestSummary tests = new TestSummary();
        public string returnValue;
        public string exception;
        public string path;
        public int width;
        public int height;
        public List<string> files = new List<string>();
        public List<ConsoleEntryData> console = new List<ConsoleEntryData>();
        public List<string> notes = new List<string>();
        public List<string> logs = new List<string>();
        public EditorStatusData editor = new EditorStatusData();
    }

    /// <summary>The command being run, saved to AgentBridge/state/current.json so it survives domain reloads.</summary>
    [Serializable]
    internal sealed class RunningState
    {
        public BridgeRequest request = new BridgeRequest();
        public string sessionId;
        public string phase;
        public string label;
        public string receivedUtc;
        public string startedUtc;
        public string phaseUtc;
        public string lastBusyUtc;
        public int compileStartsAtStart;
        public string testGuid;
        public int testsTotal;
        public int testsDone;
        public int testsFailed;
        public string currentTest;
        public bool runFinished;
        public bool cancelRequested;
        public TestSummary tests = new TestSummary();
        public List<string> sceneSetupPaths = new List<string>();
        public List<bool> sceneSetupLoaded = new List<bool>();
        public int sceneSetupActive = -1;
        public List<string> envKeys = new List<string>();
        public List<string> envOld = new List<string>();
        public List<bool> envHadOld = new List<bool>();
        public string returnValue;
        public string exception;
        public int exceptionLogs;
        public int errorLogs;
        public long lastFileSize = -1;
        public List<string> files = new List<string>();
        public List<ConsoleEntryData> console = new List<ConsoleEntryData>();
        public List<string> notes = new List<string>();
        public List<string> logs = new List<string>();
        public string lastLog;
    }

    [Serializable]
    internal sealed class AssemblyMessages
    {
        public string assembly;
        public string finishedUtc;
        public List<CompileMessageData> messages = new List<CompileMessageData>();
    }

    /// <summary>The latest compiler messages per assembly, saved to AgentBridge/state/compile.json.</summary>
    [Serializable]
    internal sealed class CompileStore
    {
        public int starts;
        public string lastStartedUtc;
        public string lastFinishedUtc;
        public List<AssemblyMessages> assemblies = new List<AssemblyMessages>();
    }
}
