using UnityEngine;

// The one game script of the benchmark scene: spins, counts frames, and shows "Ready" one second into Play.
public class Mover : MonoBehaviour
{
    public float speed = 1f;
    public int ticks;
    public GameObject ready;
    float started;

    void Start()
    {
        started = Time.time;
        if (ready != null) ready.SetActive(false);
    }

    void Update()
    {
        ticks++;
        transform.Rotate(0f, speed * 30f * Time.deltaTime, 0f);
        if (ready != null && !ready.activeSelf && Time.time - started >= 1f) ready.SetActive(true);
    }
}
