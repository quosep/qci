# Quosep QCI

QCI is the canonical, language-neutral quantum circuit intermediate representation for Quosep. It defines circuit structure and operation semantics without implementing execution, simulation backends, backend capability negotiation, or general-purpose serialization adapters.

## Responsibilities

- Circuit and operation types identified by the QCI component SemVer.
- Gate set: I, X, Y, Z, H, S, Sdg, T, Tdg, Rx, Ry, Rz, Cz, and Swap.
- Ordered targets, positive and negative controls, typed numeric or symbolic parameters, measurement/reset, structured classical if/else, and operation identifiers.
- Structural validation of QCI SemVer, indices, arity, parameter counts and expression types, feature declarations, duplicate operands, and duplicate operation IDs.
- Conservative Clifford classification for fixed gates, parameterized quarter-turn rotations, and controlled Pauli operations.

QCI does not execute circuits. State-vector reference execution, seeded trajectory execution, backend capability declarations, and backend preflight belong to QSim or to the relevant execution backend.

## Data representation

The Rust API is the in-process representation. Components in the same process pass typed `Circuit` and `Operation` values, references, and owned buffers directly; they do not serialize the IR just to call another component.

The optional `archive` feature implements the pinned rkyv 0.8.18 archive encoding governed by QCI SemVer for compatible Rust process-boundary exchange. It provides validated zero-copy views and owned decoding. This feature is disabled by default. The QCI Cap'n Proto schema is in `schemas/qci.capnp` and is compiled in CI. Generated Rust/BEAM bindings and cross-language conformance fixtures remain pending.

Numeric-only callers may continue to populate the legacy `params` field. New producers SHOULD populate `parameter_values`; the two fields are mutually exclusive. A symbolic expression requires the `parameters.symbolic` required feature and every occurrence of a symbol name in one circuit must use the same declared type.

Example:

```rust
use std::collections::HashMap;
use quosep_qci::{
    Circuit, ExpressionType, GateOperation, Operation, ParameterExpression,
    ParameterValue,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
let mut circuit = Circuit::new(1);
circuit.required_features.push("parameters.symbolic".into());

let mut rotation = GateOperation::new(Gate::Rz, vec![0]);
rotation.parameter_values.push(ParameterValue::Expression(
    ParameterExpression::plus(
        ParameterExpression::pi(),
        ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
    ),
));
circuit.operations.push(Operation::Gate(rotation.clone()));
circuit.validate()?;

let bindings = HashMap::from([("theta".to_owned(), 0.25)]);
let bound = circuit.bind_parameters(&bindings)?;
let Operation::Gate(bound_rotation) = &bound.operations[0] else {
    unreachable!("the example circuit contains one gate")
};
assert!((bound_rotation.params[0].value - (std::f64::consts::PI + 0.25)).abs() < 1e-12);
Ok(())
}
```

## Classical control

Control-flow bodies are stored in a flat circuit-owned block arena rather than recursively nested Rust values. This keeps the in-memory and rkyv representations finite while allowing nested branches through block references.

```rust
use quosep_qci::{ClassicalExpression, Circuit, Gate, GateOperation, Operation};

let mut circuit = Circuit::new(2);
circuit.num_clbits = 1;
circuit.required_features.push("dynamic.classical_if".into());

let then_block = circuit.add_block(vec![
    Operation::Gate(GateOperation::new(Gate::X, vec![1])),
]);
circuit.operations.push(Operation::IfElse {
    condition: ClassicalExpression::bit(0),
    then_block,
    else_block: None,
    op_id: Some("feed-forward".into()),
});
circuit.validate()?;
```

A branch block may itself contain IfElse operations that reference further blocks. Every block MUST be referenced exactly once from the circuit entry; cycles, shared blocks, invalid indices, and unreachable blocks are rejected. The validator limits nested IfElse depth to 64.


Measurement writes its sampled result into the addressed classical bit. A later IfElse evaluates its boolean condition against the current classical register and executes exactly one branch. Conditions support bit reads, boolean literals, NOT, AND, OR, and XOR. Nested IfElse operations are supported up to a validation depth of 64.

Circuits containing IfElse MUST declare the required feature `dynamic.classical_if`. Branches are validated in full, including both mutually exclusive arms. Operation IDs are unique across the entire circuit, including both branches. Execution backends must preflight the feature before execution.

JSON serialization and compatibility are intentionally not provided.

## Conventions

- Qubit 0 is the least-significant state-vector bit.
- targets[0] is the least-significant bit in the gate-local basis.
- Operations execute in array order.
- Rotation parameters use the explicit angle.f64.rad type. They may be finite binary64 values or typed symbolic expressions with explicit variable bindings.
- Controlled-X is X with a positive control.

## Development

Run `cargo test`, `cargo test --all-features`, `cargo fmt --check`, and `cargo clippy --all-targets --all-features -- -D warnings`. Enable `archive` when using `to_archive`, `archive_view`, or `from_archive`.

See the QCI specification in the Quosep docs repository for the normative contract.
