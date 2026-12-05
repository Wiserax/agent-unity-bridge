// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using UnityEditor;
using UnityEngine;

namespace AgentBridge
{
    /// <summary>
    /// Shows what the bridge is doing where a human can always see it: in the editor's window title
    /// ("... | Agent bridge: idle") and in a small dockable window (Tools > Agent Bridge > Status Window).
    /// </summary>
    [InitializeOnLoad]
    internal static class BridgeTitle
    {
        static BridgeTitle()
        {
            if (!Bridge.IsBridgeProcess)
            {
                return;
            }

            EditorApplication.updateMainWindowTitle += OnTitle;
            Bridge.LabelChanged += Refresh;
            EditorApplication.delayCall += Refresh;
        }

        private static void OnTitle(ApplicationTitleDescriptor descriptor)
        {
            descriptor.title += "  |  Agent bridge: " + Bridge.Label;
        }

        private static void Refresh()
        {
            EditorApplication.UpdateMainWindowTitle();
            BridgeWindow.RepaintAll();
        }
    }

    internal sealed class BridgeWindow : EditorWindow
    {
        private static BridgeWindow _instance;

        [MenuItem("Tools/Agent Bridge/Status Window")]
        private static void Open()
        {
            GetWindow<BridgeWindow>(false, "Agent Bridge", true).minSize = new Vector2(220, 60);
        }

        [MenuItem("Tools/Agent Bridge/Open bridge.log")]
        private static void OpenLog()
        {
            EditorUtility.RevealInFinder(System.IO.Path.Combine(Bridge.Root, "bridge.log"));
        }

        public static void RepaintAll()
        {
            if (_instance != null)
            {
                _instance.Repaint();
            }
        }

        private void OnEnable()
        {
            _instance = this;
        }

        private void OnGUI()
        {
            var style = new GUIStyle(EditorStyles.boldLabel) { wordWrap = true };
            GUILayout.Label("Agent bridge: " + Bridge.Label, style);
            if (Bridge.Current != null)
            {
                GUILayout.Label($"command {Bridge.Current.request.command} ({Bridge.Current.request.id})", EditorStyles.miniLabel);
            }

            if (!string.IsNullOrEmpty(Bridge.LastResultLine))
            {
                GUILayout.Label("last: " + Bridge.LastResultLine, EditorStyles.wordWrappedMiniLabel);
            }

            GUILayout.Label("Agents send commands with the unity-bridge tool; they never start or quit Unity.", EditorStyles.wordWrappedMiniLabel);
        }
    }
}
