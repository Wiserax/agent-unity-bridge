using NUnit.Framework;

public class BenchTests
{
    [Test] public void Adds() { Assert.AreEqual(4, 2 + 2); }
    [Test] public void Concatenates() { Assert.AreEqual("ab", "a" + "b"); }
    [Test] public void Compares() { Assert.Less(1, 2); }
}
