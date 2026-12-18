use crate::codegen::abi::{NativeFuncSpec, NativeType};
use crate::codegen::compiler::CompiledArtifact;
use std::collections::BTreeSet;

fn ctypes_for_native(ty: &NativeType) -> String {
    match ty {
        NativeType::I64 => "_pys_ct.c_int64".to_string(),
        NativeType::F64 => "_pys_ct.c_double".to_string(),
        NativeType::Bool => "_pys_ct.c_bool".to_string(),
        NativeType::Void => "None".to_string(),
        NativeType::StrView => "_PysStrView".to_string(),
        NativeType::SliceI64 => "_PysSliceI64".to_string(),
        NativeType::SliceF64 => "_PysSliceF64".to_string(),
        NativeType::Struct(sh) | NativeType::StructVal(sh) => {
            format!("_pys_ct.POINTER(_PysStruct_{})", sh.name)
        }
        NativeType::SliceStruct(sh) => format!("_PysSliceStruct_{}", sh.name),
    }
}

#[derive(Debug, Clone)]
pub struct NativeBridgeInjection {
    /// Header code placed before user code (defines `_PysTrapInfo`, structs, and `_pys_wrap_<fn>`).
    pub header_code: String,
    /// One-line binding statements `(py_name, "<name> = _pys_wrap_<name>(<name>)")` to place right after each `def`.
    pub post_def_bindings: Vec<(String, String)>,
}

/// Build Python ctypes bridge code binding compiled C++20 `.so` regions right after each `def`
/// so both top-level script calls and nested calls immediately execute native C++20!
pub fn build_native_bridge(
    file_display: &str,
    compiled_pairs: &[(NativeFuncSpec, CompiledArtifact)],
) -> NativeBridgeInjection {
    if compiled_pairs.is_empty() {
        return NativeBridgeInjection {
            header_code: String::new(),
            post_def_bindings: Vec::new(),
        };
    }

    let mut out = String::new();
    out.push_str("import ctypes as _pys_ct\n");
    out.push_str(
        r#"class _PysTrapInfo(_pys_ct.Structure):
    _fields_ = [("status", _pys_ct.c_int32), ("pys_line", _pys_ct.c_uint32), ("pys_col", _pys_ct.c_uint32)]
class _PysStrView(_pys_ct.Structure):
    _fields_ = [("data", _pys_ct.c_void_p), ("len", _pys_ct.c_size_t)]
class _PysSliceI64(_pys_ct.Structure):
    _fields_ = [("data", _pys_ct.c_void_p), ("len", _pys_ct.c_size_t)]
class _PysSliceF64(_pys_ct.Structure):
    _fields_ = [("data", _pys_ct.c_void_p), ("len", _pys_ct.c_size_t)]
_pys_as_utf8 = _pys_ct.pythonapi.PyUnicode_AsUTF8AndSize
_pys_as_utf8.argtypes = [_pys_ct.py_object, _pys_ct.POINTER(_pys_ct.c_ssize_t)]
_pys_as_utf8.restype = _pys_ct.c_void_p
def _pys_make_str_view(s):
    sz = _pys_ct.c_ssize_t(0)
    ptr = _pys_as_utf8(s, _pys_ct.byref(sz))
    return _PysStrView(ptr, sz.value)
def _pys_buf_ptr(obj, slice_cls):
    if hasattr(obj, "buffer_info"):
        ptr, n = obj.buffer_info()
        return slice_cls(ptr, n), obj
    if hasattr(obj, "__array_interface__"):
        ai = obj.__array_interface__
        return slice_cls(ai["data"][0], len(obj)), obj
    mv = memoryview(obj)
    c_arr = (_pys_ct.c_char * mv.nbytes).from_buffer(mv)
    return slice_cls(_pys_ct.addressof(c_arr), len(obj)), (mv, c_arr)
"#,
    );

    let mut emitted_structs = BTreeSet::new();
    for (spec, _) in compiled_pairs {
        for p in &spec.params {
            if let NativeType::Struct(sh)
            | NativeType::StructVal(sh)
            | NativeType::SliceStruct(sh) = &p.ty
            {
                if emitted_structs.insert(sh.name.clone()) {
                    let fields: Vec<String> = sh
                        .fields
                        .iter()
                        .map(|f| {
                            let ct = match f.ty {
                                crate::frontend::types::PysType::Int => "_pys_ct.c_int64",
                                crate::frontend::types::PysType::Float => "_pys_ct.c_double",
                                crate::frontend::types::PysType::Bool => "_pys_ct.c_bool",
                                _ => "_pys_ct.c_int64",
                            };
                            format!("({:?}, {})", f.name, ct)
                        })
                        .collect();
                    out.push_str(&format!(
                        "class _PysStruct_{sn}(_pys_ct.Structure):\n    _fields_ = [{fs}]\nclass _PysSliceStruct_{sn}(_pys_ct.Structure):\n    _fields_ = [(\"data\", _pys_ct.c_void_p), (\"len\", _pys_ct.c_size_t)]\n",
                        sn = sh.name,
                        fs = fields.join(", ")
                    ));
                }
            }
        }
    }

    let mut bindings = Vec::new();
    for (spec, art) in compiled_pairs {
        let mut argtypes: Vec<String> = spec
            .params
            .iter()
            .map(|p| ctypes_for_native(&p.ty))
            .collect();
        argtypes.push("_pys_ct.POINTER(_PysTrapInfo)".to_string());
        let restype = ctypes_for_native(&spec.ret);
        let param_names: Vec<&str> = spec.params.iter().map(|p| p.name.as_str()).collect();
        let all_params = param_names.join(", ");

        out.push_str(&format!(
            "def _pys_wrap_{py}(_fb):\n    _lib = _pys_ct.CDLL({so:?})\n    _cfn = getattr(_lib, {sym:?})\n    _cfn.argtypes = [{args}]\n    _cfn.restype = {ret}\n    def _wrapper({all_params}):\n        _trap = _PysTrapInfo(0, 0, 0)\n        _keepalive = []\n",
            py = spec.py_name,
            so = art.so_path.display().to_string(),
            sym = art.c_symbol,
            args = argtypes.join(", "),
            ret = restype,
            all_params = all_params,
        ));

        let mut call_args = Vec::new();
        for p in &spec.params {
            match &p.ty {
                NativeType::I64 => {
                    out.push_str(&format!(
                        "        if {n} > 9223372036854775807 or {n} < -9223372036854775808: return _fb({all_params})\n",
                        n = p.name
                    ));
                    call_args.push(p.name.clone());
                }
                NativeType::F64 | NativeType::Bool => {
                    call_args.push(p.name.clone());
                }
                NativeType::StrView => {
                    out.push_str(&format!(
                        "        _sv_{n} = _pys_make_str_view({n})\n        _keepalive.append({n})\n",
                        n = p.name
                    ));
                    call_args.push(format!("_sv_{}", p.name));
                }
                NativeType::SliceI64 => {
                    out.push_str(&format!(
                        "        _sl_{n}, _ka_{n} = _pys_buf_ptr({n}, _PysSliceI64)\n        _keepalive.append(_ka_{n})\n",
                        n = p.name
                    ));
                    call_args.push(format!("_sl_{}", p.name));
                }
                NativeType::SliceF64 => {
                    out.push_str(&format!(
                        "        _sl_{n}, _ka_{n} = _pys_buf_ptr({n}, _PysSliceF64)\n        _keepalive.append(_ka_{n})\n",
                        n = p.name
                    ));
                    call_args.push(format!("_sl_{}", p.name));
                }
                NativeType::Struct(sh) | NativeType::StructVal(sh) => {
                    let field_vals: Vec<String> = sh
                        .fields
                        .iter()
                        .map(|f| format!("{}[{:?}]", p.name, f.name))
                        .collect();
                    out.push_str(&format!(
                        "        _st_{n} = _PysStruct_{sn}({fv})\n",
                        n = p.name,
                        sn = sh.name,
                        fv = field_vals.join(", ")
                    ));
                    call_args.push(format!("_pys_ct.byref(_st_{})", p.name));
                }
                NativeType::SliceStruct(sh) => {
                    let field_vals: Vec<String> = sh
                        .fields
                        .iter()
                        .map(|f| format!("_it[{:?}]", f.name))
                        .collect();
                    out.push_str(&format!(
                        "        _arr_{n} = (_PysStruct_{sn} * len({n}))(*(_PysStruct_{sn}({fv}) for _it in {n}))\n        _keepalive.append(_arr_{n})\n        _slst_{n} = _PysSliceStruct_{sn}(_pys_ct.addressof(_arr_{n}) if len({n}) else 0, len({n}))\n",
                        n = p.name,
                        sn = sh.name,
                        fv = field_vals.join(", ")
                    ));
                    call_args.push(format!("_slst_{}", p.name));
                }
                NativeType::Void => {}
            }
        }
        call_args.push("_pys_ct.byref(_trap)".to_string());

        out.push_str(&format!("        _res = _cfn({})\n", call_args.join(", ")));
        out.push_str(&format!(
            "        if _trap.status == 1: return _fb({all_params})\n"
        ));
        out.push_str(&format!(
            "        if _trap.status == 2: raise ZeroDivisionError(f\"division by zero at {file_display}:{{_trap.pys_line}}:{{_trap.pys_col}}\")\n"
        ));
        out.push_str(&format!(
            "        if _trap.status == 3: raise IndexError(f\"index out of range at {file_display}:{{_trap.pys_line}}:{{_trap.pys_col}}\")\n"
        ));
        out.push_str(&format!(
            "        if _trap.status == 4: raise ValueError(f\"invalid value at {file_display}:{{_trap.pys_line}}:{{_trap.pys_col}}\")\n"
        ));
        out.push_str("        return _res\n    return _wrapper\n");

        bindings.push((
            spec.py_name.clone(),
            format!("{n} = _pys_wrap_{n}({n})", n = spec.py_name),
        ));
    }

    NativeBridgeInjection {
        header_code: out,
        post_def_bindings: bindings,
    }
}
