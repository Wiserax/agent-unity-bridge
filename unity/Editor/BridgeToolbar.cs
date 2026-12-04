// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using UnityEditor;
using UnityEditor.Toolbars;

namespace AgentBridge
{
    /// <summary>A label in the middle of the main toolbar, next to Play: "Agent bridge: idle".</summary>
    internal static class BridgeToolbar
    {
        private const string Path = "Agent Bridge/Status";

        [MainToolbarElement(Path, defaultDockPosition = MainToolbarDockPosition.Middle)]
        private static MainToolbarElement Create()
        {
            string label = Bridge.Label ?? "idle";
            string shown = label.Length > 60 ? label.Substring(0, 60) + "..." : label;
            return new MainToolbarLabel(new MainToolbarContent("Agent bridge: " + shown,
                "Agents drive this editor through the unity-bridge tool. Full text: " + label));
        }

        [InitializeOnLoadMethod]
        private static void Hook()
        {
            if (!Bridge.IsBridgeProcess)
            {
                return;
            }

            Bridge.LabelChanged += () => MainToolbar.Refresh(Path);
        }
    }
}
