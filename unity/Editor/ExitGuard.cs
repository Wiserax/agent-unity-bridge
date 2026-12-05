// Agent-Unity Bridge. Editor side: runs inside the open Unity editor.
using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;
using System.Reflection.Emit;
using UnityEditor;
using UnityEngine;

namespace AgentBridge
{
    /// <summary>
    /// Reads the IL of a method (and what it calls in the project's own assemblies) to find EditorApplication.Exit,
    /// which would close the permanent editor and cannot be cancelled. A call inside a method that also reads
    /// Application.isBatchMode counts as guarded: in this visible editor that branch never runs.
    /// </summary>
    internal static class ExitGuard
    {
        internal sealed class Finding
        {
            public string Chain;
            public bool Guarded;
        }

        private static OpCode[] _one;
        private static OpCode[] _two;

        public static List<Finding> Scan(MethodBase root, int maxDepth)
        {
            var found = new List<Finding>();
            Visit(root, Short(root), 0, maxDepth, new HashSet<MethodBase>(), found);
            return found;
        }

        /// <summary>Calls to EditorApplication.Exit (up to two calls deep) from the test classes of the project's test assemblies.</summary>
        public static List<Finding> ScanTestAssemblies()
        {
            var found = new List<Finding>();
            var seen = new HashSet<MethodBase>();
            foreach (Assembly assembly in AppDomain.CurrentDomain.GetAssemblies())
            {
                if (!IsProjectAssembly(assembly) || assembly == typeof(ExitGuard).Assembly ||
                    !assembly.GetReferencedAssemblies().Any(a => a.Name == "nunit.framework"))
                {
                    continue;
                }

                Type[] types;
                try
                {
                    types = assembly.GetTypes();
                }
                catch (ReflectionTypeLoadException e)
                {
                    types = e.Types.Where(t => t != null).ToArray();
                }

                foreach (Type type in types.Where(IsTestType))
                {
                    const BindingFlags all = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance |
                        BindingFlags.Static | BindingFlags.DeclaredOnly;
                    foreach (MethodBase method in type.GetMethods(all).Cast<MethodBase>().Concat(type.GetConstructors(all)))
                    {
                        Visit(method, Short(method), 0, 2, seen, found);
                    }
                }
            }

            return found;
        }

        private static readonly HashSet<string> TestAttributes = new HashSet<string>
        {
            "TestAttribute", "UnityTestAttribute", "TestCaseAttribute", "TestCaseSourceAttribute", "SetUpAttribute",
            "TearDownAttribute", "OneTimeSetUpAttribute", "OneTimeTearDownAttribute", "UnitySetUpAttribute",
            "UnityTearDownAttribute", "UnityOneTimeSetUpAttribute", "UnityOneTimeTearDownAttribute",
        };

        private static bool IsTestType(Type type)
        {
            try
            {
                if (type.GetInterfaces().Any(i => i.Name == "IPrebuildSetup" || i.Name == "IPostBuildCleanup"))
                {
                    return true;
                }

                if (type.GetCustomAttributesData().Any(a => a.AttributeType.Name == "TestFixtureAttribute"))
                {
                    return true;
                }

                const BindingFlags all = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.Instance |
                    BindingFlags.Static | BindingFlags.DeclaredOnly;
                return type.GetMethods(all).Any(m => m.GetCustomAttributesData().Any(a => TestAttributes.Contains(a.AttributeType.Name)));
            }
            catch (Exception)
            {
                return false;
            }
        }

        private static void Visit(MethodBase method, string chain, int depth, int maxDepth, HashSet<MethodBase> seen, List<Finding> found)
        {
            if (method == null || !seen.Add(method))
            {
                return;
            }

            List<MethodBase> callees = Callees(method, out bool readsBatchMode);
            foreach (MethodBase callee in callees)
            {
                if (callee.DeclaringType == typeof(EditorApplication) && callee.Name == "Exit")
                {
                    found.Add(new Finding { Chain = chain + " -> EditorApplication.Exit", Guarded = readsBatchMode });
                    continue;
                }

                if (depth >= maxDepth || callee.DeclaringType == null || !IsProjectAssembly(callee.DeclaringType.Assembly))
                {
                    continue;
                }

                Visit(callee, chain + " -> " + Short(callee), depth + 1, maxDepth, seen, found);

                // Iterators and async methods: the body lives in MoveNext of a compiler-generated class.
                if (callee is ConstructorInfo && callee.DeclaringType.Name.Contains("<"))
                {
                    MethodInfo moveNext = callee.DeclaringType.GetMethod("MoveNext",
                        BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
                    Visit(moveNext, chain + " -> " + Short(callee.DeclaringType.DeclaringType) + " (iterator)", depth + 1, maxDepth, seen, found);
                }
            }
        }

        private static bool IsProjectAssembly(Assembly assembly)
        {
            string location;
            try
            {
                location = assembly.IsDynamic ? "" : assembly.Location;
            }
            catch (Exception)
            {
                return false;
            }

            string name = assembly.GetName().Name;
            return location.Replace('\\', '/').Contains("/Library/ScriptAssemblies/") &&
                !name.StartsWith("Unity.", StringComparison.Ordinal) &&
                !name.StartsWith("UnityEngine.", StringComparison.Ordinal) &&
                !name.StartsWith("UnityEditor.", StringComparison.Ordinal);
        }

        private static List<MethodBase> Callees(MethodBase method, out bool readsBatchMode)
        {
            readsBatchMode = false;
            var list = new List<MethodBase>();
            byte[] il;
            try
            {
                il = method.GetMethodBody()?.GetILAsByteArray();
            }
            catch (Exception)
            {
                return list;
            }

            if (il == null)
            {
                return list;
            }

            BuildTables();
            Type[] typeArgs = method.DeclaringType != null && method.DeclaringType.IsGenericType ? method.DeclaringType.GetGenericArguments() : null;
            Type[] methodArgs = method is MethodInfo && method.IsGenericMethod ? method.GetGenericArguments() : null;
            int i = 0;
            while (i < il.Length)
            {
                OpCode op;
                byte b = il[i++];
                if (b == 0xFE && i < il.Length)
                {
                    op = _two[il[i++]];
                }
                else
                {
                    op = _one[b];
                }

                int size = OperandSize(op.OperandType, il, i);
                if (op.OperandType == OperandType.InlineMethod && i + 4 <= il.Length)
                {
                    int token = BitConverter.ToInt32(il, i);
                    try
                    {
                        MethodBase callee = method.Module.ResolveMethod(token, typeArgs, methodArgs);
                        if (callee != null)
                        {
                            list.Add(callee);
                            if (callee.DeclaringType == typeof(Application) && callee.Name == "get_isBatchMode")
                            {
                                readsBatchMode = true;
                            }
                        }
                    }
                    catch (Exception)
                    {
                        // Unresolvable token (generic context): skip.
                    }
                }

                i += size;
            }

            return list;
        }

        private static int OperandSize(OperandType type, byte[] il, int at)
        {
            switch (type)
            {
                case OperandType.InlineNone:
                    return 0;
                case OperandType.ShortInlineBrTarget:
                case OperandType.ShortInlineI:
                case OperandType.ShortInlineVar:
                    return 1;
                case OperandType.InlineVar:
                    return 2;
                case OperandType.InlineI8:
                case OperandType.InlineR:
                    return 8;
                case OperandType.InlineSwitch:
                    return at + 4 <= il.Length ? 4 + 4 * BitConverter.ToInt32(il, at) : 4;
                default:
                    return 4;
            }
        }

        private static void BuildTables()
        {
            if (_one != null)
            {
                return;
            }

            _one = new OpCode[256];
            _two = new OpCode[256];
            foreach (FieldInfo field in typeof(OpCodes).GetFields(BindingFlags.Public | BindingFlags.Static))
            {
                if (field.GetValue(null) is OpCode op)
                {
                    ushort value = (ushort) op.Value;
                    if (op.Size == 1)
                    {
                        _one[value & 0xFF] = op;
                    }
                    else
                    {
                        _two[value & 0xFF] = op;
                    }
                }
            }
        }

        private static string Short(MemberInfo member)
        {
            if (member == null)
            {
                return "?";
            }

            return member is Type t ? t.Name : (member.DeclaringType?.Name ?? "") + "." + member.Name;
        }
    }
}
