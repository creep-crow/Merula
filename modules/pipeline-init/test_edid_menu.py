# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Manual EDID orchestration regression. Registry/device/driver calls mocked."""

import contextlib
import json
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import call, patch, Mock
import uuid
import edid_menu as m


class MenuTests(unittest.TestCase):
    endpoint = "{0.0.0.00000000}.{441f7c79-46cd-4823-9304-e2ac70e409f5}"
    binding = dict(
        endpoint=endpoint,
        container="container",
        monitor="TEST\\instance",
        adapter="PCI\\TEST\\GPU",
    )

    def setUp(self):
        root = m.ROOT / "build/edid-regression-20261023/fixtures"
        root.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=root)
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name) / "operation"

    def execute(self, **changes):
        values = dict(
            check_default=Mock(),
            support=Mock(return_value=dict(atmos=False, dtsx=False)),
            wait_supported=Mock(return_value=(True, dict(atmos=True, dtsx=True), None)),
            endpoint_binding=Mock(return_value=self.binding),
            ps=Mock(return_value="reloaded"),
        )
        values.update(changes)
        with contextlib.ExitStack() as stack:
            stack.enter_context(
                patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1)
            )
            for key, value in values.items():
                stack.enter_context(patch.object(m, key, value))
            plan = stack.enter_context(
                patch.object(
                    m.edid, "plan", return_value=dict(oldBlock="a", newBlock="b")
                )
            )
            mutate = stack.enter_context(patch.object(m.edid, "mutate"))
            result = m.enable(self.endpoint, self.output)
        self.assertEqual(
            json.loads((self.output / "result.json").read_text(encoding="utf8")), result
        )
        return result, values, plan, mutate

    def test_enable_writes_then_reloads_exact_gpu_then_verifies(self):
        result, values, plan, mutate = self.execute()
        self.assertTrue(
            result["verified"] and result["overrideApplied"] and result["reloaded"]
        )
        plan.assert_called_once_with(
            self.endpoint,
            self.binding["monitor"],
            self.output / "transaction",
            profile="both",
            binding=self.binding,
        )
        mutate.assert_called_once_with(
            str(self.output / "transaction" / "edid-plan.json"),
            binding=self.binding,
        )
        self.assertEqual(values["check_default"].call_count, 2)
        self.assertEqual(
            values["endpoint_binding"].call_args_list,
            [call(self.endpoint), call(self.endpoint)],
        )
        values["wait_supported"].assert_called_once_with(self.endpoint)
        self.assertEqual(
            values["ps"].call_args.args[1:], ("-InstanceId", self.binding["adapter"])
        )

    def test_already_supported_is_noop(self):
        result, values, plan, mutate = self.execute(
            support=Mock(return_value=dict(atmos=True, dtsx=False))
        )
        self.assertTrue(result["verified"] and result["alreadySupported"])
        self.assertFalse(result["overrideApplied"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()
        values["endpoint_binding"].assert_not_called()

    def test_changed_default_never_writes(self):
        result, values, plan, mutate = self.execute(
            check_default=Mock(side_effect=ValueError("changed"))
        )
        self.assertFalse(result["verified"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_binding_failure_never_writes(self):
        result, values, plan, mutate = self.execute(
            endpoint_binding=Mock(side_effect=ValueError("ambiguous"))
        )
        self.assertFalse(result["verified"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_binding_changed_after_plan_never_writes(self):
        result, values, plan, mutate = self.execute(
            endpoint_binding=Mock(
                side_effect=[self.binding, dict(self.binding, monitor="other")]
            )
        )
        self.assertFalse(result["verified"])
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_reload_failure_retains_transaction_without_claiming_success(self):
        result, values, plan, mutate = self.execute(
            ps=Mock(side_effect=RuntimeError("reload failed"))
        )
        self.assertFalse(result["verified"])
        self.assertTrue(result["overrideApplied"])
        self.assertFalse(result["reloaded"])
        self.assertIn("plan", result)

    def test_unchanged_edid_is_not_reloaded(self):
        with (
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(m, "check_default"),
            patch.object(m, "support", return_value=dict(a=False)),
            patch.object(m, "endpoint_binding", return_value=self.binding),
            patch.object(
                m.edid,
                "plan",
                return_value=dict(
                    oldBlock="a", newBlock="a", oldBlockHadOverride=False
                ),
            ),
            patch.object(m.edid, "mutate") as mutate,
            patch.object(m, "ps") as reload,
        ):
            result = m.enable(self.endpoint, self.output)
        self.assertFalse(result["verified"])
        mutate.assert_not_called()
        reload.assert_not_called()

    def test_existing_override_is_reloaded_without_redundant_mutation(self):
        with (
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(m, "check_default") as check_default,
            patch.object(
                m,
                "support",
                return_value=dict(atmos=False, dtsx=False),
            ),
            patch.object(
                m,
                "wait_supported",
                return_value=(True, dict(atmos=True, dtsx=True), None),
            ) as wait_supported,
            patch.object(m, "endpoint_binding", return_value=self.binding) as binding,
            patch.object(
                m.edid,
                "plan",
                return_value=dict(oldBlock="a", newBlock="a", oldBlockHadOverride=True),
            ),
            patch.object(m.edid, "mutate") as mutate,
            patch.object(m, "ps", return_value="reloaded") as reload,
        ):
            result = m.enable(self.endpoint, self.output)
        self.assertTrue(result["verified"] and result["reloaded"])
        self.assertFalse(result["overrideApplied"])
        self.assertTrue(result["overrideAlreadyPresent"])
        self.assertEqual(result["afterSupport"], dict(atmos=True, dtsx=True))
        mutate.assert_not_called()
        reload.assert_called_once_with(
            m.Path(__file__).with_name("Reload-Display.ps1"),
            "-InstanceId",
            self.binding["adapter"],
            timeout=60,
        )
        wait_supported.assert_called_once_with(self.endpoint)
        self.assertEqual(check_default.call_count, 2)
        self.assertEqual(binding.call_count, 2)

    def test_transport_filter(self):
        self.assertTrue(m.eligible(9, "HDAUDIO", r"{1}.HDAUDIO\device"))
        for bus in ("USB", "ROOT", "SWD"):
            self.assertFalse(m.eligible(9, bus, r"{1}.HDAUDIO\device"))
        self.assertFalse(m.eligible(1, "HDAUDIO", r"{1}.HDAUDIO\device"))

    def test_verification_timeout_is_failure_even_after_write(self):
        result, values, plan, mutate = self.execute(
            wait_supported=Mock(
                return_value=(
                    False,
                    dict(atmos=False, dtsx=False),
                    "transient WinRT error",
                )
            )
        )
        self.assertFalse(result["verified"])
        self.assertTrue(result["overrideApplied"] and result["reloaded"])
        self.assertEqual(result["afterSupport"], dict(atmos=False, dtsx=False))
        self.assertEqual(result["lastQueryError"], "transient WinRT error")
        self.assertIn("did not become available", result["error"])

    def test_delayed_convergence_propagates_after_support_and_last_query_error(self):
        result, values, plan, mutate = self.execute(
            wait_supported=Mock(
                return_value=(
                    True,
                    dict(atmos=True, dtsx=False),
                    "device restarting",
                )
            )
        )
        self.assertTrue(
            result["verified"] and result["overrideApplied"] and result["reloaded"]
        )
        self.assertEqual(result["afterSupport"], dict(atmos=True, dtsx=False))
        self.assertEqual(result["lastQueryError"], "device restarting")
        self.assertNotIn("error", result)

    def test_container_binding_requires_unique_active_monitor(self):
        sys.path.insert(0, str(m.ROOT / "modules/pipeline-init"))
        import edid_probe

        container = uuid.UUID("09390aef-9b55-5bf2-bff3-a83a03104203")
        props = {
            m.FORM: (9, m.w.REG_DWORD),
            m.ENUMERATOR: ("HDAUDIO", m.w.REG_SZ),
            m.INSTANCE: (r"{1}.HDAUDIO\device", m.w.REG_SZ),
            m.CONTAINER: (
                bytes.fromhex("4800000001000000") + container.bytes_le,
                m.w.REG_BINARY,
            ),
        }

        @contextlib.contextmanager
        def key(root, path):
            yield (
                props
                if path.endswith("Properties")
                else {"ContainerID": (str(container), m.w.REG_SZ)}
            )

        monitors = [dict(active_in_desktop=True, registry_identity="TEST\\one")]
        with (
            patch.object(m.w, "OpenKey", side_effect=key),
            patch.object(m.w, "QueryValueEx", side_effect=lambda k, n: k[n]),
            patch.object(edid_probe, "display_snapshot", return_value=monitors),
            patch.object(
                m,
                "ps",
                return_value=json.dumps(dict(monitor="TEST\\one", adapter="PCI\\GPU")),
            ) as query,
        ):
            self.assertEqual(m.endpoint_binding(self.endpoint)["monitor"], "TEST\\one")
            monitors.append(dict(active_in_desktop=True, registry_identity="TEST\\two"))
            with self.assertRaisesRegex(ValueError, "exactly one"):
                m.endpoint_binding(self.endpoint)
            self.assertEqual(query.call_count, 1)

    def test_check_default_uses_com_on_windows_without_powershell(self):
        with (
            patch.object(m.os, "name", "nt"),
            patch.object(
                m, "default_endpoint_com", return_value=self.endpoint.upper()
            ) as com,
            patch.object(m, "ps") as ps_mock,
        ):
            m.check_default(self.endpoint)
        com.assert_called_once_with(0)
        ps_mock.assert_not_called()

        with (
            patch.object(m.os, "name", "nt"),
            patch.object(
                m,
                "default_endpoint_com",
                return_value="{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}",
            ) as com,
            patch.object(m, "ps") as ps_mock,
        ):
            with self.assertRaisesRegex(ValueError, "Default render endpoint changed"):
                m.check_default(self.endpoint)
        com.assert_called_once_with(0)
        ps_mock.assert_not_called()

        with (
            patch.object(m.os, "name", "posix"),
            patch.object(
                m, "ps", return_value=json.dumps({"console": self.endpoint})
            ) as ps_mock,
        ):
            m.check_default(self.endpoint)
        ps_mock.assert_called_once()
        self.assertEqual(
            Path(ps_mock.call_args.args[0]).name, "Get-DefaultRenderEndpoint.ps1"
        )

    def test_support_uses_single_query_batch_call(self):
        payload = json.dumps(
            {
                "endpoint": self.endpoint,
                "supported": {
                    "DolbyAtmosForHomeTheater": True,
                    "DTSXForHomeTheater": False,
                },
                "active": "",
                "selected": "",
            }
        )
        with patch.object(m, "ps", return_value=payload) as ps_mock:
            result = m.support(self.endpoint)
        self.assertEqual(
            result,
            {"DolbyAtmosForHomeTheater": True, "DTSXForHomeTheater": False},
        )
        ps_mock.assert_called_once()
        self.assertEqual(Path(ps_mock.call_args.args[0]).name, "Spatial-Format.ps1")
        self.assertEqual(
            ps_mock.call_args.args[1:],
            (
                "-Action",
                "query-batch",
                "-Endpoint",
                self.endpoint,
                "-Formats",
                ",".join(m.HT),
            ),
        )

        malformed = json.dumps(
            {"endpoint": self.endpoint, "supported": {"DolbyAtmosForHomeTheater": True}}
        )
        with patch.object(m, "ps", return_value=malformed):
            with self.assertRaises(KeyError):
                m.support(self.endpoint)

    def test_wait_supported_uses_single_wait_supported_call(self):
        payload = json.dumps(
            {
                "endpoint": self.endpoint,
                "matched": True,
                "supported": {
                    "DolbyAtmosForHomeTheater": True,
                    "DTSXForHomeTheater": False,
                },
                "active": "",
                "selected": "",
                "attempts": 6,
                "elapsedMs": 5020,
                "lastQueryError": "transient",
            }
        )
        with patch.object(m, "ps", return_value=payload) as ps_mock:
            matched, supported, last_error = m.wait_supported(self.endpoint)
        self.assertTrue(matched)
        self.assertEqual(
            supported,
            {"DolbyAtmosForHomeTheater": True, "DTSXForHomeTheater": False},
        )
        self.assertEqual(last_error, "transient")
        ps_mock.assert_called_once()
        self.assertEqual(Path(ps_mock.call_args.args[0]).name, "Spatial-Format.ps1")
        self.assertEqual(
            ps_mock.call_args.args[1:],
            (
                "-Action",
                "wait-supported",
                "-Endpoint",
                self.endpoint,
                "-Formats",
                ",".join(m.HT),
                "-TimeoutSeconds",
                "45",
                "-PollIntervalMs",
                "1000",
            ),
        )
        self.assertEqual(ps_mock.call_args.kwargs, {"timeout": 60})

        timeout_payload = json.dumps(
            {
                "endpoint": self.endpoint,
                "matched": False,
                "supported": None,
                "active": "",
                "selected": "",
                "attempts": 46,
                "elapsedMs": 45000,
                "lastQueryError": "WinRT unavailable",
            }
        )
        with patch.object(m, "ps", return_value=timeout_payload):
            matched, supported, last_error = m.wait_supported(self.endpoint)
        self.assertFalse(matched)
        self.assertIsNone(supported)
        self.assertEqual(last_error, "WinRT unavailable")

    def test_endpoint_binding_re_resolves_adapter_when_monitor_identity_unchanged(self):
        sys.path.insert(0, str(m.ROOT / "modules/pipeline-init"))
        import edid_probe

        container = uuid.UUID("09390aef-9b55-5bf2-bff3-a83a03104203")
        props = {
            m.FORM: (9, getattr(m.w, "REG_DWORD", 4)),
            m.ENUMERATOR: ("HDAUDIO", m.w.REG_SZ),
            m.INSTANCE: (r"{1}.HDAUDIO\device", m.w.REG_SZ),
            m.CONTAINER: (
                bytes.fromhex("4800000001000000") + container.bytes_le,
                m.w.REG_BINARY,
            ),
        }

        @contextlib.contextmanager
        def key(root, path):
            if path.endswith("Properties"):
                yield props
            else:
                yield {"ContainerID": (str(container), m.w.REG_SZ)}

        monitors = [dict(active_in_desktop=True, registry_identity="TEST\\one")]
        resolve_responses = iter(
            [
                json.dumps(dict(monitor="TEST\\one", adapter="PCI\\GPU\\1")),
                json.dumps(dict(monitor="TEST\\one", adapter="PCI\\GPU\\2")),
            ]
        )
        with (
            patch.object(m.w, "OpenKey", side_effect=key),
            patch.object(m.w, "QueryValueEx", side_effect=lambda k, n: k[n]),
            patch.object(edid_probe, "display_snapshot", return_value=monitors),
            patch.object(
                m, "ps", side_effect=lambda *a, **kw: next(resolve_responses)
            ) as ps_mock,
        ):
            first = m.endpoint_binding(self.endpoint)
            second = m.endpoint_binding(self.endpoint)
            self.assertEqual(first["monitor"], "TEST\\one")
            self.assertEqual(first["adapter"], "PCI\\GPU\\1")
            self.assertEqual(second["monitor"], "TEST\\one")
            self.assertEqual(second["container"], first["container"])
            self.assertEqual(second["adapter"], "PCI\\GPU\\2")
            self.assertNotEqual(first, second)
            self.assertEqual(ps_mock.call_count, 2)

    def _run_end_to_end_enable(
        self,
        *,
        before_supported=None,
        wait_response=None,
        mutate_container_during_plan=False,
        mutate_adapter_during_plan=False,
        output_subdir="run",
    ):
        sys.path.insert(0, str(m.ROOT / "modules/pipeline-init"))
        import edid_probe
        from test_edid_transactions import Registry, fixture

        monitor = r"TEST0001\instance"
        subkey = (
            r"SYSTEM\CurrentControlSet\Enum\DISPLAY"
            + "\\"
            + monitor
            + r"\Device Parameters"
        )
        container = uuid.UUID("09390aef-9b55-5bf2-bff3-a83a03104203")
        alt_container = uuid.UUID("11111111-2222-3333-4444-555555555555")
        guid = self.endpoint.split(".")[-1]
        reg = Registry(subkey, fixture(), {})
        props_path = m.PROPS + "\\" + guid + "\\Properties"
        display_path = r"SYSTEM\CurrentControlSet\Enum\DISPLAY" + "\\" + monitor
        reg.values[props_path] = {
            m.FORM: (9, getattr(m.w, "REG_DWORD", 4)),
            m.ENUMERATOR: ("HDAUDIO", reg.REG_SZ),
            m.INSTANCE: (r"{1}.HDAUDIO\device", reg.REG_SZ),
            m.CONTAINER: (
                bytes.fromhex("4800000001000000") + container.bytes_le,
                reg.REG_BINARY,
            ),
        }
        reg.values[display_path] = {"ContainerID": (str(container), reg.REG_SZ)}

        ps_calls = []
        before_map = (
            before_supported
            if before_supported is not None
            else {name: False for name in m.HT}
        )
        wait_payload = (
            wait_response
            if wait_response is not None
            else {
                "endpoint": self.endpoint,
                "matched": True,
                "supported": {name: True for name in m.HT},
                "active": "",
                "selected": "",
                "attempts": 1,
                "elapsedMs": 12,
            }
        )

        resolve_state = {"adapter": "PCI\\TEST\\GPU"}

        def fake_ps(script, *args, timeout=15):
            name = Path(script).name
            ps_calls.append((name, args, timeout))
            if name == "Spatial-Format.ps1":
                if "query-batch" in args:
                    return json.dumps(
                        {
                            "endpoint": self.endpoint,
                            "supported": before_map,
                            "active": "",
                            "selected": "",
                        }
                    )
                if "wait-supported" in args:
                    return json.dumps(wait_payload)
            if name == "Resolve-EdidAdapter.ps1":
                return json.dumps(
                    dict(monitor=monitor, adapter=resolve_state["adapter"])
                )
            if name == "Reload-Display.ps1":
                return "reloaded"
            raise AssertionError(f"Unexpected PowerShell script: {name} {args}")

        real_plan = m.edid.plan

        def spy_plan(*args, **kwargs):
            planned = real_plan(*args, **kwargs)
            if mutate_container_during_plan:
                reg.values[props_path][m.CONTAINER] = (
                    bytes.fromhex("4800000001000000") + alt_container.bytes_le,
                    reg.REG_BINARY,
                )
                reg.values[display_path]["ContainerID"] = (
                    str(alt_container),
                    reg.REG_SZ,
                )
            if mutate_adapter_during_plan:
                resolve_state["adapter"] = "PCI\\TEST\\GPU2"
            return planned

        out_dir = self.output / output_subdir
        with (
            patch.object(m, "os", types.SimpleNamespace(name="nt")),
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(
                m, "default_endpoint_com", return_value=self.endpoint
            ) as default_com,
            patch.object(m, "w", reg),
            patch.dict("sys.modules", winreg=reg),
            patch.object(
                edid_probe,
                "display_snapshot",
                return_value=[dict(active_in_desktop=True, registry_identity=monitor)],
            ),
            patch.object(m.edid, "plan", side_effect=spy_plan),
            patch.object(m, "ps", side_effect=fake_ps),
        ):
            result = m.enable(self.endpoint, out_dir)
        self.assertEqual(
            json.loads((out_dir / "result.json").read_text(encoding="utf8")), result
        )
        return result, ps_calls, default_com

    def test_enable_spawns_at_most_five_powershell_calls_across_45s_convergence(self):
        # Already supported: 1 PowerShell call
        res_already, calls_already, _ = self._run_end_to_end_enable(
            before_supported={
                "DolbyAtmosForHomeTheater": True,
                "DTSXForHomeTheater": False,
            },
            output_subdir="already",
        )
        self.assertTrue(res_already["verified"] and res_already["alreadySupported"])
        self.assertEqual(len(calls_already), 1)
        self.assertEqual(calls_already[0][0], "Spatial-Format.ps1")

        # Immediate success: 5 PowerShell calls (with full pre-apply adapter re-verification)
        res_imm, calls_imm, default_com = self._run_end_to_end_enable(
            output_subdir="immediate"
        )
        self.assertTrue(
            res_imm["verified"] and res_imm["overrideApplied"] and res_imm["reloaded"]
        )
        self.assertEqual(default_com.call_args_list, [call(0), call(0)])
        self.assertEqual(
            [name for name, _, _ in calls_imm],
            [
                "Spatial-Format.ps1",
                "Resolve-EdidAdapter.ps1",
                "Resolve-EdidAdapter.ps1",
                "Reload-Display.ps1",
                "Spatial-Format.ps1",
            ],
        )
        self.assertLessEqual(len(calls_imm), 5)
        self.assertEqual(
            calls_imm[0][1],
            (
                "-Action",
                "query-batch",
                "-Endpoint",
                self.endpoint,
                "-Formats",
                ",".join(m.HT),
            ),
        )
        self.assertEqual(
            calls_imm[4][1],
            (
                "-Action",
                "wait-supported",
                "-Endpoint",
                self.endpoint,
                "-Formats",
                ",".join(m.HT),
                "-TimeoutSeconds",
                "45",
                "-PollIntervalMs",
                "1000",
            ),
        )
        self.assertEqual(calls_imm[4][2], 60)

        # Simulated 45-second delayed convergence: still <= 5 PowerShell calls
        res_delayed, calls_delayed, _ = self._run_end_to_end_enable(
            wait_response={
                "endpoint": self.endpoint,
                "matched": True,
                "supported": {
                    "DolbyAtmosForHomeTheater": True,
                    "DTSXForHomeTheater": False,
                },
                "active": "",
                "selected": "",
                "attempts": 45,
                "elapsedMs": 44200,
                "lastQueryError": "device busy during reload",
            },
            output_subdir="delayed-45s",
        )
        self.assertTrue(res_delayed["verified"])
        self.assertEqual(
            res_delayed["afterSupport"],
            {"DolbyAtmosForHomeTheater": True, "DTSXForHomeTheater": False},
        )
        self.assertEqual(res_delayed["lastQueryError"], "device busy during reload")
        self.assertEqual(len(calls_delayed), 5)

        # 45-second timeout: still <= 5 PowerShell calls, diagnostics preserved
        res_timeout, calls_timeout, _ = self._run_end_to_end_enable(
            wait_response={
                "endpoint": self.endpoint,
                "matched": False,
                "supported": {
                    "DolbyAtmosForHomeTheater": False,
                    "DTSXForHomeTheater": False,
                },
                "active": "",
                "selected": "",
                "attempts": 46,
                "elapsedMs": 45012,
                "lastQueryError": "WinRT query failed",
            },
            output_subdir="timeout-45s",
        )
        self.assertFalse(res_timeout["verified"])
        self.assertTrue(res_timeout["overrideApplied"] and res_timeout["reloaded"])
        self.assertEqual(
            res_timeout["afterSupport"],
            {"DolbyAtmosForHomeTheater": False, "DTSXForHomeTheater": False},
        )
        self.assertEqual(res_timeout["lastQueryError"], "WinRT query failed")
        self.assertIn("did not become available", res_timeout["error"])
        self.assertEqual(len(calls_timeout), 5)

        # ContainerID changed before apply (same monitor name): detected before write/reload
        res_changed, calls_changed, _ = self._run_end_to_end_enable(
            mutate_container_during_plan=True,
            output_subdir="binding-changed",
        )
        self.assertFalse(res_changed["verified"])
        self.assertFalse(res_changed["overrideApplied"])
        self.assertFalse(res_changed["reloaded"])
        self.assertIn("binding changed", res_changed["error"])
        self.assertEqual(
            [name for name, _, _ in calls_changed],
            [
                "Spatial-Format.ps1",
                "Resolve-EdidAdapter.ps1",
                "Resolve-EdidAdapter.ps1",
            ],
        )

        # Monitor identity & ContainerID unchanged, but GPU parent changed before apply:
        # re-resolved via Resolve-EdidAdapter.ps1 and rejected without writing or reloading.
        res_gpu_changed, calls_gpu_changed, _ = self._run_end_to_end_enable(
            mutate_adapter_during_plan=True,
            output_subdir="gpu-parent-changed",
        )
        self.assertFalse(res_gpu_changed["verified"])
        self.assertFalse(res_gpu_changed["overrideApplied"])
        self.assertFalse(res_gpu_changed["reloaded"])
        self.assertIn("binding changed", res_gpu_changed["error"])
        self.assertEqual(
            [name for name, _, _ in calls_gpu_changed],
            [
                "Spatial-Format.ps1",
                "Resolve-EdidAdapter.ps1",
                "Resolve-EdidAdapter.ps1",
            ],
        )


if __name__ == "__main__":
    unittest.main()
