using UnityEditor.SceneManagement;
// Builds the benchmark scene once (run through `unity-bridge run bench/project/setup_scene.cs`): a camera,
// a light, a floor, the Player cube with Mover, and a "Ready" marker Mover shows one second into Play.
var scene = EditorSceneManager.NewScene(NewSceneSetup.DefaultGameObjects, NewSceneMode.Single);
var floor = GameObject.CreatePrimitive(PrimitiveType.Plane);
floor.name = "Floor";
var player = GameObject.CreatePrimitive(PrimitiveType.Cube);
player.name = "Player";
player.transform.position = new Vector3(0f, 0.5f, 0f);
var ready = new GameObject("Ready");
var mover = player.AddComponent(Kit.TypeOf("Mover")) as MonoBehaviour;
Kit.Set(mover, "ready", ready);
var cam = Camera.main;
cam.transform.position = new Vector3(0f, 2.5f, -5f);
cam.transform.rotation = Quaternion.Euler(20f, 0f, 0f);
EditorSceneManager.SaveScene(scene, "Assets/Scenes/Bench.unity");
EditorBuildSettings.scenes = new[] { new EditorBuildSettingsScene("Assets/Scenes/Bench.unity", true) };
return "scene saved: " + scene.path;
