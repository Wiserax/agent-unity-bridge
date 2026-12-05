// unity-bridge run examples/scenario.cs /abs/path/shop.png
// One command: open a screen, wait for it, speed the game up, capture a still, report what is on screen.
// "arg" is the optional second argument of the command. Anything with "yield" runs over many frames.
Kit.Log(Kit.Tap("Shop"));
yield return Kit.Until(() => Kit.Active("Shop View"), 10, "the shop to open");

Kit.TimeScale(8f);
yield return Kit.Seconds(1);
Kit.TimeScale(1f);

yield return Kit.Shot(arg);
Kit.Result("texts on screen: " + string.Join(" | ", Kit.Texts().Select(t => t.text).Take(10)));
