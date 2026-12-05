// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using UnityEditor;

namespace AgentBridge
{
    /// <summary>Small helpers for `unity-bridge execute AgentBridge.BridgeTools.&lt;Method&gt; [arg]`.</summary>
    public static class BridgeTools
    {
        /// <summary>Sets the Game view "Mute Audio" toggle: "on" or "off".</summary>
        public static string SetMute(string state)
        {
            EditorUtility.audioMasterMute = state == "on";
            return "audioMasterMute = " + EditorUtility.audioMasterMute;
        }
    }
}
