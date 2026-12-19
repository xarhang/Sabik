# Sabik Error Codes (`E001`–`E012`)

All diagnostics report 1-based `line` and 1-based Unicode scalar `column` coordinates mapped back to the original `.pys` / `.py` source file.

| Code | Name | Meaning | Typical Fix |
| :--- | :--- | :--- | :--- |
| `E001` | `TypeMismatch` | Return value, call argument, binary operation, or `await` operand does not match the expected type. | Convert the value or update the type annotation. |
| `E002` | `IncompatibleReassignment` | Reassigning an existing typed variable to an incompatible type. | Keep the variable's declared type, widen its annotation (e.g. `int \| str`), or use a new variable. |
| `E003` | `MissingTypeAnnotation` | Parameter or return type annotation missing in strict mode (`.pys` or `# sabik: strict`). | Add explicit annotations or run `sabik check --fix` to insert `: Any` / `-> Any`. |
| `E004` | `InterfaceFieldError` | Missing required field or wrong field type on an `interface` or inline `{ key: type }` object. | Provide all required fields with matching types. |
| `E005` | `UndefinedSymbol` | Reference to a variable, function, or type not defined in scope or prelude. | Import or declare the symbol before use. |
| `E006` | `ArityMismatch` | Function called with too few or too many positional arguments. | Match the function's parameter count. |
| `E007` | `InvalidSubscript` | Indexing/subscripting a non-subscriptable type or using an invalid key/index type. | Check the container type or key name (for `interface`/inline shapes). |
| `E008` | `SyntaxError` | Python 3.14 / `.pys` syntax error reported by `ruff_python_parser`. | Fix the syntax at the reported line and column. |
| `E009` | `RuntimeValidationError` | Runtime boundary validation failed (e.g. `parse_json[T]` received malformed JSON or mismatched fields). | Validate or sanitize external input before passing it to strict boundaries. |
| `E010` | `ImportResolutionError` | Imported module or stub could not be resolved. | Verify the module path or install the package into `.venv` (`sabik add`). |
| `E011` | `CapabilityViolation` | A `@pure` or `@allow(...)` function directly or transitively invokes a disallowed side effect (FS, network, env, subprocess). | Remove the side effect or explicitly grant the capability via `@allow(...)`. |
| `E012` | `ParallelSafetyError` | A `par_range` loop performs a non-reductive shared mutation or unsafe side effect across iterations. | Use a plain scalar reduction (`+=`) or replace `par_range` with `range`. |
