use std::collections::{HashMap, HashSet};
use thiserror::Error;

mod classical;
mod expression;
pub use classical::{ClassicalExpression, ClassicalExpressionError};
pub use expression::{ExpressionError, ExpressionType, ParameterExpression};

pub const QCI_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct Circuit {
    pub qci_version: String,
    pub num_qubits: u32,
    
    pub num_clbits: u32,
    
    pub required_features: Vec<String>,
    
    pub optional_features: Vec<String>,
    pub operations: Vec<Operation>,
    /// Flat operation-block arena referenced by structured control-flow operations.
    pub blocks: Vec<OperationBlock>,
}

impl Circuit {
    pub fn new(num_qubits: u32) -> Self {
        Self { qci_version: QCI_VERSION.into(), num_qubits, num_clbits: 0,
            required_features: vec![], optional_features: vec![], operations: vec![], blocks: vec![] }
    }

    /// Returns a numeric-only circuit with every symbolic gate parameter resolved.
    ///
    /// The source circuit is not mutated. The symbolic-parameters required
    /// feature is removed from the returned circuit after all expressions bind.
    pub fn bind_parameters(
        &self,
        bindings: &HashMap<String, f64>,
    ) -> Result<Self, ParameterBindingError> {
        self.validate()?;
        let mut bound = self.clone();
        bind_operation_parameters(&mut bound.operations, bindings)?;
        for block in &mut bound.blocks {
            bind_operation_parameters(&mut block.operations, bindings)?;
        }
        bound
            .required_features
            .retain(|feature| feature != "parameters.symbolic");
        bound.validate()?;
        Ok(bound)
    }

    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.qci_version != QCI_VERSION {
            return Err(ValidationError::UnsupportedVersion(self.qci_version.clone()));
        }
        let has_symbolic = all_operations_have_symbolic_parameters(&self.operations)
            || self.blocks.iter().any(|block| all_operations_have_symbolic_parameters(&block.operations));
        let has_classical_if = self.operations.iter().chain(
            self.blocks.iter().flat_map(|block| block.operations.iter())
        ).any(|operation| matches!(operation, Operation::IfElse { .. }));
        if has_symbolic
            && !self.required_features.iter().any(|feature| feature == "parameters.symbolic")
        {
            return Err(ValidationError::MissingRequiredFeature {
                operation: 0,
                feature: "parameters.symbolic".into(),
            });
        }
        if has_classical_if
            && !self.required_features.iter().any(|feature| feature == "dynamic.classical_if")
        {
            return Err(ValidationError::MissingRequiredFeature {
                operation: 0,
                feature: "dynamic.classical_if".into(),
            });
        }

        let mut context = ValidationContext {
            num_qubits: self.num_qubits,
            num_clbits: self.num_clbits,
            ids: HashSet::new(),
            symbols: HashMap::new(),
            visited_blocks: vec![false; self.blocks.len()],
            operation_index: 0,
        };
        validate_operations(&self.operations, &self.blocks, &mut context, 0)?;
        if let Some(block) = context.visited_blocks.iter().position(|visited| !visited) {
            return Err(ValidationError::UnreferencedOperationBlock(block as u32));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub enum Operation {
    Gate(GateOperation),
    Measure { qubit: u32, target: u32,  op_id: Option<String> },
    Reset { qubit: u32,  op_id: Option<String> },
    Barrier {  qubits: Vec<u32>,  op_id: Option<String> },
    IfElse {
        condition: ClassicalExpression,
        then_block: u32,
        else_block: Option<u32>,
        op_id: Option<String>,
    },
}

const MAX_CONTROL_FLOW_DEPTH: usize = 64;

fn all_operations_have_symbolic_parameters(operations: &[Operation]) -> bool {
    operations.iter().any(|operation| match operation {
        Operation::Gate(gate) => gate.parameter_values.iter().any(
            |value| matches!(value, ParameterValue::Expression(_)),
        ),
        _ => false,
    })
}

fn bind_operation_parameters(
    operations: &mut [Operation],
    bindings: &HashMap<String, f64>,
) -> Result<(), ParameterBindingError> {
    for operation in operations {
        if let Operation::Gate(gate) = operation {
            if !gate.parameter_values.is_empty() {
                gate.params = gate.resolve_parameters(bindings)?;
                gate.parameter_values.clear();
            }
        }
    }
    Ok(())
}

struct ValidationContext {
    num_qubits: u32,
    num_clbits: u32,
    ids: HashSet<String>,
    symbols: HashMap<String, ExpressionType>,
    visited_blocks: Vec<bool>,
    operation_index: usize,
}

fn validate_operations(
    operations: &[Operation],
    blocks: &[OperationBlock],
    context: &mut ValidationContext,
    depth: usize,
) -> Result<(), ValidationError> {
    for operation in operations {
        let index = context.operation_index;
        context.operation_index += 1;
        if depth > MAX_CONTROL_FLOW_DEPTH {
            return Err(ValidationError::ControlFlowNestingTooDeep {
                operation: index,
                maximum: MAX_CONTROL_FLOW_DEPTH,
            });
        }
        if let Some(id) = operation.op_id() {
            if !context.ids.insert(id.to_owned()) {
                return Err(ValidationError::DuplicateOperationId(id.into()));
            }
        }
        match operation {
            Operation::Gate(gate) => {
                gate.validate(context.num_qubits, index)?;
                for value in &gate.parameter_values {
                    if let ParameterValue::Expression(expression) = value {
                        for (name, value_type) in expression.variable_types().map_err(|error| {
                            ValidationError::InvalidParameterExpression {
                                operation: index,
                                message: error.to_string(),
                            }
                        })? {
                            if let Some(previous) =
                                context.symbols.insert(name.clone(), value_type)
                            {
                                if previous != value_type {
                                    return Err(ValidationError::ConflictingSymbolType {
                                        operation: index,
                                        name,
                                        first: previous,
                                        second: value_type,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            Operation::Barrier { qubits, .. } => {
                let mut seen = HashSet::new();
                for &qubit in qubits {
                    check_qubit(qubit, context.num_qubits, index)?;
                    if !seen.insert(qubit) {
                        return Err(ValidationError::DuplicateOperand {
                            operation: index,
                            qubit,
                        });
                    }
                }
            }
            Operation::Measure { qubit, target, .. } => {
                check_qubit(*qubit, context.num_qubits, index)?;
                if *target >= context.num_clbits {
                    return Err(ValidationError::ClassicalBitOutOfRange {
                        operation: index,
                        bit: *target,
                        count: context.num_clbits,
                    });
                }
            }
            Operation::Reset { qubit, .. } => {
                check_qubit(*qubit, context.num_qubits, index)?
            }
            Operation::IfElse {
                condition,
                then_block,
                else_block,
                ..
            } => {
                for bit in condition.referenced_bits().map_err(|error| {
                    ValidationError::InvalidClassicalExpression {
                        operation: index,
                        message: error.to_string(),
                    }
                })? {
                    if bit >= context.num_clbits {
                        return Err(ValidationError::ClassicalBitOutOfRange {
                            operation: index,
                            bit,
                            count: context.num_clbits,
                        });
                    }
                }
                for block_id in std::iter::once(then_block).chain(else_block.iter()) {
                    let block_index = *block_id as usize;
                    if block_index >= blocks.len() {
                        return Err(ValidationError::InvalidOperationBlock {
                            operation: index,
                            block: *block_id,
                            count: blocks.len(),
                        });
                    }
                    if context.visited_blocks[block_index] {
                        return Err(ValidationError::ReusedOperationBlock {
                            operation: index,
                            block: *block_id,
                        });
                    }
                    context.visited_blocks[block_index] = true;
                    validate_operations(
                        &blocks[block_index].operations,
                        blocks,
                        context,
                        depth + 1,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// A flat block of operations referenced by an IfElse operation.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct OperationBlock {
    pub operations: Vec<Operation>,
}

impl OperationBlock {
    pub fn new(operations: Vec<Operation>) -> Self {
        Self { operations }
    }
}

impl Circuit {
    /// Adds a branch block and returns its stable index within this circuit.
    pub fn add_block(&mut self, operations: Vec<Operation>) -> u32 {
        let index = self.blocks.len() as u32;
        self.blocks.push(OperationBlock::new(operations));
        index
    }
}

impl Operation {
    pub fn op_id(&self) -> Option<&str> {
        match self {
            Self::Gate(g) => g.op_id.as_deref(),
            Self::Measure { op_id, .. } | Self::Reset { op_id, .. } | Self::Barrier { op_id, .. } | Self::IfElse { op_id, .. } => op_id.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct GateOperation {
    pub gate: Gate,
    pub targets: Vec<u32>,
    
    /// Legacy numeric-only parameter list. New producers should use `parameter_values`.
    pub params: Vec<Parameter>,
    /// Canonical parameter list supporting both numeric and symbolic values.
    pub parameter_values: Vec<ParameterValue>,
    
    pub controls: Vec<Control>,
    
    pub op_id: Option<String>,
}

impl GateOperation {
    pub fn new(gate: Gate, targets: Vec<u32>) -> Self {
        Self { gate, targets, params: vec![], parameter_values: vec![], controls: vec![], op_id: None }
    }

    /// Conservatively classifies this operation as Clifford.
    ///
    /// Controlled Pauli operations with at most one control are Clifford.
    /// Controlled non-Pauli gates and multi-controlled operations are not
    /// classified as Clifford by this initial classifier.
    pub fn is_clifford(&self) -> bool {
        if self.controls.is_empty() {
            return match self.gate {
                Gate::Rx | Gate::Ry | Gate::Rz => {
                    let parameter = if self.parameter_values.is_empty() {
                        self.params.first().copied()
                    } else {
                        match self.parameter_values.first() {
                            Some(ParameterValue::Numeric(parameter)) => Some(*parameter),
                            _ => None,
                        }
                    };
                    let Some(parameter) = parameter else { return false };
                    let quarter_turns = parameter.value / std::f64::consts::FRAC_PI_2;
                    (quarter_turns - quarter_turns.round()).abs()
                        <= 16.0 * f64::EPSILON * quarter_turns.abs().max(1.0)
                }
                gate => gate.is_clifford(),
            };
        }
        self.controls.len() == 1 && matches!(self.gate, Gate::I | Gate::X | Gate::Y | Gate::Z)
    }

    fn validate(&self, count: u32, operation: usize) -> Result<(), ValidationError> {
        if self.targets.len() != self.gate.arity() {
            return Err(ValidationError::InvalidGateArity { operation, gate: self.gate, expected: self.gate.arity(), actual: self.targets.len() });
        }
        if !self.params.is_empty() && !self.parameter_values.is_empty() {
            return Err(ValidationError::MixedParameterRepresentations { operation });
        }
        let parameter_count = if self.parameter_values.is_empty() { self.params.len() } else { self.parameter_values.len() };
        if parameter_count != self.gate.parameter_count() {
            return Err(ValidationError::InvalidParameterCount { operation, gate: self.gate, expected: self.gate.parameter_count(), actual: parameter_count });
        }
        if self.params.iter().any(|p| !p.value.is_finite() || p.parameter_type != ParameterType::AngleF64Rad) {
            return Err(ValidationError::NonFiniteParameter { operation, gate: self.gate });
        }
        for value in &self.parameter_values {
            match value {
                ParameterValue::Numeric(parameter) if !parameter.value.is_finite() || parameter.parameter_type != ParameterType::AngleF64Rad => {
                    return Err(ValidationError::NonFiniteParameter { operation, gate: self.gate });
                }
                ParameterValue::Numeric(_) => {}
                ParameterValue::Expression(expression) => {
                    let expression_type = expression.expression_type().map_err(|error| ValidationError::InvalidParameterExpression { operation, message: error.to_string() })?;
                    if expression_type != ExpressionType::AngleF64Rad {
                        return Err(ValidationError::InvalidParameterExpression { operation, message: "gate parameter expression must have type angle.f64.rad".into() });
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        for &q in &self.targets {
            check_qubit(q, count, operation)?;
            if !seen.insert(q) { return Err(ValidationError::DuplicateOperand { operation, qubit: q }); }
        }
        for control in &self.controls {
            check_qubit(control.qubit, count, operation)?;
            if !seen.insert(control.qubit) { return Err(ValidationError::DuplicateOperand { operation, qubit: control.qubit }); }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub enum Gate {
    I, X, Y, Z, H, S,
     Sdg,
    T,
     Tdg,
     Rx,
     Ry,
     Rz,
     Cz,
     Swap,
}

impl Gate {
    pub fn arity(self) -> usize { match self { Self::Cz | Self::Swap => 2, _ => 1 } }
    pub fn parameter_count(self) -> usize { match self { Self::Rx | Self::Ry | Self::Rz => 1, _ => 0 } }

    /// Returns whether the gate is Clifford for every valid parameter value.
    /// Parameterized rotations are handled by GateOperation::is_clifford.
    pub fn is_clifford(self) -> bool {
        matches!(self, Self::I | Self::X | Self::Y | Self::Z | Self::H |
            Self::S | Self::Sdg | Self::Cz | Self::Swap)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct Control { pub qubit: u32,  pub value: bool }

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct Parameter {
    
    pub parameter_type: ParameterType,
    pub value: f64,
}

impl Parameter {
    pub fn angle_radians(value: f64) -> Self {
        Self { parameter_type: ParameterType::AngleF64Rad, value }
    }
}

impl GateOperation {
    /// Resolves the canonical parameter list to finite numeric radians.
    pub fn resolve_parameters(
        &self,
        bindings: &std::collections::HashMap<String, f64>,
    ) -> Result<Vec<Parameter>, ExpressionError> {
        if self.parameter_values.is_empty() {
            return Ok(self.params.clone());
        }
        self.parameter_values.iter().map(|value| match value {
            ParameterValue::Numeric(parameter) => Ok(*parameter),
            ParameterValue::Expression(expression) => {
                if expression.expression_type()? != ExpressionType::AngleF64Rad {
                    return Err(ExpressionError::TypeMismatch {
                        left: expression.expression_type()?,
                        right: ExpressionType::AngleF64Rad,
                    });
                }
                Ok(Parameter::angle_radians(expression.evaluate(bindings)?))
            }
        }).collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub enum ParameterValue {
    Numeric(Parameter),
    Expression(ParameterExpression),
}

impl From<Parameter> for ParameterValue {
    fn from(value: Parameter) -> Self { Self::Numeric(value) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub enum ParameterType {
    
    AngleF64Rad,
}

#[derive(Debug, Error)]
pub enum ParameterBindingError {
    #[error("source or bound circuit is invalid: {0}")]
    InvalidCircuit(#[from] ValidationError),
    #[error("parameter expression binding failed: {0}")]
    Expression(#[from] ExpressionError),
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ValidationError {
    #[error("unsupported QCI component version: {0}")]
    UnsupportedVersion(String),
    #[error("operation {operation}: qubit {qubit} outside 0..{count}")]
    QubitOutOfRange { operation: usize, qubit: u32, count: u32 },
    #[error("operation {operation}: classical bit {bit} outside 0..{count}")]
    ClassicalBitOutOfRange { operation: usize, bit: u32, count: u32 },
    #[error("operation {operation}: duplicate qubit operand {qubit}")]
    DuplicateOperand { operation: usize, qubit: u32 },
    #[error("operation {operation}: {gate:?} expects {expected} targets, got {actual}")]
    InvalidGateArity { operation: usize, gate: Gate, expected: usize, actual: usize },
    #[error("operation {operation}: {gate:?} expects {expected} parameters, got {actual}")]
    InvalidParameterCount { operation: usize, gate: Gate, expected: usize, actual: usize },
    #[error("operation {operation}: {gate:?} has a non-finite parameter")]
    NonFiniteParameter { operation: usize, gate: Gate },
    #[error("operation {operation}: legacy and canonical parameter representations cannot both be populated")]
    MixedParameterRepresentations { operation: usize },
    #[error("operation {operation}: missing required feature {feature}")]
    MissingRequiredFeature { operation: usize, feature: String },
    #[error("operation {operation}: invalid parameter expression: {message}")]
    InvalidParameterExpression { operation: usize, message: String },
    #[error("operation {operation}: symbol {name} has conflicting types {first:?} and {second:?}")]
    ConflictingSymbolType { operation: usize, name: String, first: ExpressionType, second: ExpressionType },
    #[error("duplicate operation id: {0}")]
    DuplicateOperationId(String),
    #[error("operation {operation}: invalid classical expression: {message}")]
    InvalidClassicalExpression { operation: usize, message: String },
    #[error("operation {operation}: control-flow nesting exceeds maximum depth {maximum}")]
    ControlFlowNestingTooDeep { operation: usize, maximum: usize },
    #[error("operation {operation}: block {block} is outside 0..{count}")]
    InvalidOperationBlock { operation: usize, block: u32, count: usize },
    #[error("operation {operation}: block {block} is referenced more than once")]
    ReusedOperationBlock { operation: usize, block: u32 },
    #[error("operation block {0} is not reachable from the circuit entry")]
    UnreferencedOperationBlock(u32),
}

/// QCI archives carry the owning QCI component SemVer in the archived Circuit.
/// The 16-byte header contains only a stable type marker and reserved bytes;
/// compatibility is checked against the archived QCI SemVer.
#[cfg(feature = "archive")]
const ARCHIVE_MAGIC: [u8; 8] = *b"QCIARCH\0";
#[cfg(feature = "archive")]
const ARCHIVE_HEADER_LEN: usize = 16;

/// Errors raised while producing or reading a QCI archive.
#[cfg(feature = "archive")]
#[derive(Debug, Error)]
pub enum ArchiveError {
    #[error("failed to encode QCI archive: {0}")]
    Encode(String),
    #[error("invalid QCI archive: {0}")]
    InvalidArchive(String),
    #[error("unsupported QCI component version")]
    UnsupportedVersion,
    #[error("invalid circuit in QCI archive: {0}")]
    InvalidCircuit(#[from] ValidationError),
    #[error("failed to materialize QCI archive: {0}")]
    Decode(String),
}

/// A validated, zero-copy view into an archive.
///
/// The view borrows the backing byte buffer. It must not outlive that buffer.
/// Access validates rkyv's structural invariants; call `Circuit::from_archive`
/// when semantic QCI validation and an owned Circuit are required.
#[cfg(feature = "archive")]
pub struct CircuitArchiveView<'a> {
    archive: &'a rkyv::Archived<Circuit>,
}

#[cfg(feature = "archive")]
impl<'a> CircuitArchiveView<'a> {
    /// Returns the archived circuit without allocating or materializing it.
    pub fn circuit(&self) -> &rkyv::Archived<Circuit> {
        self.archive
    }

    /// Returns the QCI component SemVer embedded in the archived circuit.
    pub fn qci_version(&self) -> &str {
        self.archive.qci_version.as_str()
    }
}

#[cfg(feature = "archive")]
impl Circuit {
    /// Encodes a semantically valid circuit using the QCI SemVer archive contract.
    ///
    /// The returned aligned buffer owns all bytes. The circuit is serialized
    /// directly without cloning the full QCI object graph.
    pub fn to_archive(&self) -> Result<rkyv::util::AlignedVec<16>, ArchiveError> {
        self.validate()?;
        let payload = rkyv::to_bytes::<rkyv::rancor::Error>(self)
            .map_err(|error| ArchiveError::Encode(format!("{error:?}")))?;

        let mut bytes = rkyv::util::AlignedVec::<16>::with_capacity(
            ARCHIVE_HEADER_LEN + payload.len(),
        );
        bytes.extend_from_slice(&ARCHIVE_MAGIC);
        bytes.extend_from_slice(&[0_u8; 8]);
        bytes.extend_from_slice(payload.as_slice());
        Ok(bytes)
    }

    /// Validates the archive header and structure, then returns a borrowed view.
    ///
    /// The fixed 16-byte header preserves the payload's 16-byte alignment.
    /// This is the zero-copy API and does not allocate an owned Circuit.
    pub fn archive_view(bytes: &[u8]) -> Result<CircuitArchiveView<'_>, ArchiveError> {
        if bytes.len() < ARCHIVE_HEADER_LEN {
            return Err(ArchiveError::InvalidArchive("truncated archive header".into()));
        }
        if bytes[..8] != ARCHIVE_MAGIC {
            return Err(ArchiveError::InvalidArchive("bad archive magic".into()));
        }
        if bytes[8..ARCHIVE_HEADER_LEN] != [0_u8; 8] {
            return Err(ArchiveError::InvalidArchive("reserved header bytes must be zero".into()));
        }

        let archive = rkyv::access::<rkyv::Archived<Circuit>, rkyv::rancor::Error>(
            &bytes[ARCHIVE_HEADER_LEN..],
        )
        .map_err(|error| ArchiveError::InvalidArchive(format!("{error:?}")))?;
        if archive.qci_version.as_str() != QCI_VERSION {
            return Err(ArchiveError::UnsupportedVersion);
        }
        Ok(CircuitArchiveView { archive })
    }

    /// Reads an archive, validates its structure and QCI semantics, and returns
    /// an owned Circuit. Use `archive_view` for zero-copy inspection.
    pub fn from_archive(bytes: &[u8]) -> Result<Self, ArchiveError> {
        let view = Self::archive_view(bytes)?;
        let circuit = rkyv::deserialize::<Circuit, rkyv::rancor::Error>(view.archive)
            .map_err(|error| ArchiveError::Decode(format!("{error:?}")))?;
        circuit.validate()?;
        Ok(circuit)
    }
}

fn check_qubit(q: u32, count: u32, operation: usize) -> Result<(), ValidationError> {
    if q >= count { Err(ValidationError::QubitOutOfRange { operation, qubit: q, count }) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_bad_arity_duplicates_ranges_and_parameters() {
        let mut circuit = Circuit::new(2);
        circuit.operations.push(Operation::Gate(GateOperation::new(Gate::Cz, vec![0])));
        assert!(matches!(circuit.validate(), Err(ValidationError::InvalidGateArity { .. })));

        let mut circuit = Circuit::new(2);
        circuit.operations.push(Operation::Gate(GateOperation::new(Gate::Swap, vec![0, 0])));
        assert!(matches!(circuit.validate(), Err(ValidationError::DuplicateOperand { .. })));

        let mut circuit = Circuit::new(1);
        let mut rotation = GateOperation::new(Gate::Rx, vec![0]);
        rotation.params.push(Parameter::angle_radians(f64::NAN));
        circuit.operations.push(Operation::Gate(rotation));
        assert!(matches!(circuit.validate(), Err(ValidationError::NonFiniteParameter { .. })));

        let mut circuit = Circuit::new(1);
        circuit.operations.push(Operation::Gate(GateOperation::new(Gate::X, vec![1])));
        assert!(matches!(circuit.validate(), Err(ValidationError::QubitOutOfRange { .. })));
    }

    #[test]
    fn rejects_duplicate_controls_and_operation_ids() {
        let mut circuit = Circuit::new(2);
        let mut gate = GateOperation::new(Gate::X, vec![0]);
        gate.controls.push(Control { qubit: 0, value: true });
        circuit.operations.push(Operation::Gate(gate));
        assert!(matches!(circuit.validate(), Err(ValidationError::DuplicateOperand { .. })));

        let mut circuit = Circuit::new(1);
        let mut first = GateOperation::new(Gate::X, vec![0]);
        first.op_id = Some("duplicate".into());
        let mut second = GateOperation::new(Gate::H, vec![0]);
        second.op_id = Some("duplicate".into());
        circuit.operations = vec![Operation::Gate(first), Operation::Gate(second)];
        assert!(matches!(circuit.validate(), Err(ValidationError::DuplicateOperationId(_))));
    }

    #[test]
    fn required_features_are_ir_metadata_not_backend_capabilities() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("dynamic.classical_if".into());
        assert!(circuit.validate().is_ok());
    }

    #[test]
    fn validates_classical_if_else_and_nested_operations() {
        let mut circuit = Circuit::new(1);
        circuit.num_clbits = 2;
        circuit.required_features.push("dynamic.classical_if".into());
        let then_block = circuit.add_block(vec![
            Operation::Gate(GateOperation::new(Gate::X, vec![0])),
        ]);
        let else_block = circuit.add_block(vec![
            Operation::Reset { qubit: 0, op_id: None },
        ]);
        circuit.operations.push(Operation::IfElse {
            condition: ClassicalExpression::and(
                ClassicalExpression::bit(0),
                ClassicalExpression::logical_not(ClassicalExpression::bit(1)),
            ),
            then_block,
            else_block: Some(else_block),
            op_id: Some("branch".into()),
        });
        assert!(circuit.validate().is_ok());
    }

    #[test]
    fn classical_if_requires_feature_and_valid_classical_bits() {
        let branch = Operation::IfElse {
            condition: ClassicalExpression::bit(0),
            then_block: 0,
            else_block: None,
            op_id: None,
        };
        let mut missing_feature = Circuit::new(1);
        missing_feature.num_clbits = 1;
        missing_feature.operations.push(branch.clone());
        assert!(matches!(
            missing_feature.validate(),
            Err(ValidationError::MissingRequiredFeature { feature, .. })
                if feature == "dynamic.classical_if"
        ));

        let mut invalid_bit = Circuit::new(1);
        invalid_bit.required_features.push("dynamic.classical_if".into());
        invalid_bit.operations.push(branch);
        assert!(matches!(
            invalid_bit.validate(),
            Err(ValidationError::ClassicalBitOutOfRange { bit: 0, count: 0, .. })
        ));
    }

    #[test]
    fn operation_blocks_must_be_reachable_and_referenced_once() {
        let mut unreachable = Circuit::new(1);
        unreachable.blocks.push(OperationBlock::new(Vec::new()));
        assert!(matches!(
            unreachable.validate(),
            Err(ValidationError::UnreferencedOperationBlock(0))
        ));

        let mut reused = Circuit::new(1);
        reused.required_features.push("dynamic.classical_if".into());
        let block = reused.add_block(Vec::new());
        reused.operations.push(Operation::IfElse {
            condition: ClassicalExpression::literal(true),
            then_block: block,
            else_block: Some(block),
            op_id: None,
        });
        assert!(matches!(
            reused.validate(),
            Err(ValidationError::ReusedOperationBlock { block: 0, .. })
        ));
    }

    #[test]
    fn symbolic_parameters_are_bound_inside_operation_blocks() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.extend([
            "parameters.symbolic".into(),
            "dynamic.classical_if".into(),
        ]);
        let mut rotation = GateOperation::new(Gate::Rz, vec![0]);
        rotation.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
        ));
        let block = circuit.add_block(vec![Operation::Gate(rotation)]);
        circuit.operations.push(Operation::IfElse {
            condition: ClassicalExpression::literal(true),
            then_block: block,
            else_block: None,
            op_id: None,
        });

        let bound = circuit
            .bind_parameters(&HashMap::from([("theta".to_owned(), 0.5)]))
            .unwrap();
        assert!(!bound.required_features.iter().any(|feature| feature == "parameters.symbolic"));
        let Operation::Gate(gate) = &bound.blocks[0].operations[0] else {
            panic!("gate expected");
        };
        assert!(gate.parameter_values.is_empty());
        assert_eq!(gate.params[0].value, 0.5);
        assert!(bound.validate().is_ok());
    }

    #[test]
    fn operation_ids_are_unique_across_both_if_branches() {
        let mut first = GateOperation::new(Gate::X, vec![0]);
        first.op_id = Some("same".into());
        let mut second = GateOperation::new(Gate::H, vec![0]);
        second.op_id = Some("same".into());
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("dynamic.classical_if".into());
        let then_block = circuit.add_block(vec![Operation::Gate(first)]);
        let else_block = circuit.add_block(vec![Operation::Gate(second)]);
        circuit.operations.push(Operation::IfElse {
            condition: ClassicalExpression::literal(true),
            then_block,
            else_block: Some(else_block),
            op_id: None,
        });
        assert!(matches!(
            circuit.validate(),
            Err(ValidationError::DuplicateOperationId(id)) if id == "same"
        ));
    }

    #[test]
    fn clifford_classifier_handles_fixed_gates_rotations_and_controls() {
        for gate in [Gate::I, Gate::X, Gate::Y, Gate::Z, Gate::H, Gate::S, Gate::Sdg, Gate::Cz, Gate::Swap] {
            assert!(GateOperation::new(gate, vec![0; gate.arity()]).is_clifford(), "{gate:?}");
        }
        assert!(!Gate::T.is_clifford());
        assert!(!Gate::Tdg.is_clifford());

        let mut rotation = GateOperation::new(Gate::Rx, vec![0]);
        rotation.params.push(Parameter::angle_radians(std::f64::consts::FRAC_PI_2));
        assert!(rotation.is_clifford());
        rotation.params[0].value = 0.37;
        assert!(!rotation.is_clifford());

        let mut controlled_x = GateOperation::new(Gate::X, vec![1]);
        controlled_x.controls.push(Control { qubit: 0, value: true });
        assert!(controlled_x.is_clifford());
        let mut toffoli = controlled_x.clone();
        toffoli.controls.push(Control { qubit: 2, value: true });
        assert!(!toffoli.is_clifford());
        let mut controlled_h = GateOperation::new(Gate::H, vec![1]);
        controlled_h.controls.push(Control { qubit: 0, value: true });
        assert!(!controlled_h.is_clifford());
    }

    #[test]
    fn symbolic_rotation_parameters_validate_and_resolve() {
        use std::collections::HashMap;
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
        assert!(circuit.validate().is_ok());
        let bindings = HashMap::from([("theta".to_owned(), 0.25)]);
        let resolved = rotation.resolve_parameters(&bindings).unwrap();
        assert!((resolved[0].value - (std::f64::consts::PI + 0.25)).abs() < 1.0e-12);
        assert!(!rotation.is_clifford());
    }

    #[test]
    fn symbolic_parameters_require_feature_and_valid_angle_type() {
        let mut missing_feature = Circuit::new(1);
        let mut rotation = GateOperation::new(Gate::Rx, vec![0]);
        rotation.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
        ));
        missing_feature.operations.push(Operation::Gate(rotation.clone()));
        assert!(matches!(
            missing_feature.validate(),
            Err(ValidationError::MissingRequiredFeature { feature, .. }) if feature == "parameters.symbolic"
        ));

        let mut wrong_type = Circuit::new(1);
        wrong_type.required_features.push("parameters.symbolic".into());
        rotation.parameter_values[0] = ParameterValue::Expression(ParameterExpression::scalar(1.0));
        wrong_type.operations.push(Operation::Gate(rotation));
        assert!(matches!(
            wrong_type.validate(),
            Err(ValidationError::InvalidParameterExpression { .. })
        ));
    }

    #[test]
    fn circuit_binding_materializes_numeric_parameters_without_mutating_source() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("parameters.symbolic".into());
        let mut rotation = GateOperation::new(Gate::Rz, vec![0]);
        rotation.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::plus(
                ParameterExpression::pi(),
                ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
            ),
        ));
        circuit.operations.push(Operation::Gate(rotation));

        let bindings = HashMap::from([("theta".to_owned(), 0.25)]);
        let bound = circuit.bind_parameters(&bindings).unwrap();
        assert!(circuit.required_features.contains(&"parameters.symbolic".into()));
        assert_eq!(bound.required_features, Vec::<String>::new());
        let Operation::Gate(gate) = &bound.operations[0] else { panic!("gate expected"); };
        assert!(gate.parameter_values.is_empty());
        assert!((gate.params[0].value - (std::f64::consts::PI + 0.25)).abs() < 1.0e-12);
        assert!(bound.validate().is_ok());
    }

    #[test]
    fn circuit_binding_reports_missing_symbols() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("parameters.symbolic".into());
        let mut rotation = GateOperation::new(Gate::Rx, vec![0]);
        rotation.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
        ));
        circuit.operations.push(Operation::Gate(rotation));
        assert!(matches!(
            circuit.bind_parameters(&HashMap::new()),
            Err(ParameterBindingError::Expression(ExpressionError::MissingBinding(name))) if name == "theta"
        ));
    }

    #[test]
    fn rejects_conflicting_types_for_the_same_symbol() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("parameters.symbolic".into());
        let mut scalar_use = GateOperation::new(Gate::Rz, vec![0]);
        scalar_use.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::multiply(
                ParameterExpression::variable("theta", ExpressionType::ScalarF64),
                ParameterExpression::angle_radians(2.0),
            ),
        ));
        let mut angle_use = GateOperation::new(Gate::Rx, vec![0]);
        angle_use.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
        ));
        circuit.operations = vec![Operation::Gate(scalar_use), Operation::Gate(angle_use)];
        assert!(matches!(circuit.validate(), Err(ValidationError::ConflictingSymbolType { .. })));
    }

    #[test]
    fn rejects_mixed_legacy_and_canonical_parameter_fields() {
        let mut circuit = Circuit::new(1);
        let mut rotation = GateOperation::new(Gate::Rz, vec![0]);
        rotation.params.push(Parameter::angle_radians(0.5));
        rotation.parameter_values.push(ParameterValue::Numeric(Parameter::angle_radians(0.5)));
        circuit.operations.push(Operation::Gate(rotation));
        assert!(matches!(
            circuit.validate(),
            Err(ValidationError::MixedParameterRepresentations { .. })
        ));
    }

    #[cfg(feature = "archive")]
    #[test]
    fn archive_round_trip_preserves_qci_semantics() {
        let mut circuit = Circuit::new(3);
        circuit.num_clbits = 2;
        circuit.required_features.push("dynamic.measurement".into());
        let mut rotation = GateOperation::new(Gate::Rz, vec![2]);
        rotation.params.push(Parameter::angle_radians(-0.7312345678901234));
        rotation.controls.push(Control { qubit: 0, value: false });
        rotation.op_id = Some("rotation-1".into());
        circuit.operations.push(Operation::Gate(rotation));
        circuit.operations.push(Operation::Barrier {
            qubits: vec![2, 0, 1],
            op_id: Some("barrier-1".into()),
        });
        circuit.operations.push(Operation::Measure {
            qubit: 2,
            target: 1,
            op_id: Some("measure-1".into()),
        });
        circuit.operations.push(Operation::Reset { qubit: 1, op_id: None });

        let bytes = circuit.to_archive().unwrap();
        let view = Circuit::archive_view(&bytes).unwrap();
        assert_eq!(view.qci_version(), QCI_VERSION);
        assert_eq!(view.circuit().operations.len(), 4);
        let decoded = Circuit::from_archive(&bytes).unwrap();
        assert_eq!(decoded, circuit);
        let Operation::Gate(decoded_rotation) = &decoded.operations[0] else { panic!("gate operation expected"); };
        assert_eq!(decoded_rotation.params[0].value.to_bits(), (-0.7312345678901234_f64).to_bits());
        assert_eq!(decoded_rotation.targets, vec![2]);
        assert_eq!(decoded_rotation.controls[0], Control { qubit: 0, value: false });
    }

    #[cfg(feature = "archive")]
    #[test]
    fn archive_round_trip_preserves_symbolic_parameter_expressions() {
        let mut circuit = Circuit::new(1);
        circuit.required_features.push("parameters.symbolic".into());
        let mut rotation = GateOperation::new(Gate::Rz, vec![0]);
        rotation.parameter_values.push(ParameterValue::Expression(
            ParameterExpression::plus(
                ParameterExpression::pi(),
                ParameterExpression::variable("theta", ExpressionType::AngleF64Rad),
            ),
        ));
        circuit.operations.push(Operation::Gate(rotation));

        let bytes = circuit.to_archive().unwrap();
        let decoded = Circuit::from_archive(&bytes).unwrap();
        assert_eq!(decoded, circuit);
        assert_eq!(decoded.validate(), Ok(()));
    }

    #[cfg(feature = "archive")]
    #[test]
    fn archive_round_trip_preserves_nested_classical_control() {
        let mut circuit = Circuit::new(2);
        circuit.num_clbits = 3;
        circuit.required_features.push("dynamic.classical_if".into());
        let inner_then = circuit.add_block(vec![
            Operation::Gate(GateOperation::new(Gate::X, vec![0])),
        ]);
        let inner_block = circuit.add_block(vec![Operation::IfElse {
            condition: ClassicalExpression::xor(
                ClassicalExpression::bit(1),
                ClassicalExpression::bit(2),
            ),
            then_block: inner_then,
            else_block: None,
            op_id: Some("nested".into()),
        }]);
        let outer_else = circuit.add_block(vec![
            Operation::Reset { qubit: 1, op_id: None },
        ]);
        circuit.operations.push(Operation::IfElse {
            condition: ClassicalExpression::slice_equals(vec![0, 1], 2),
            then_block: inner_block,
            else_block: Some(outer_else),
            op_id: Some("outer".into()),
        });

        let bytes = circuit.to_archive().unwrap();
        let decoded = Circuit::from_archive(&bytes).unwrap();
        assert_eq!(decoded, circuit);
        assert!(decoded.validate().is_ok());
    }

    #[cfg(feature = "archive")]
    #[test]
    fn archive_rejects_invalid_structure_and_component_version() {
        assert!(Circuit::archive_view(&[0_u8; 32]).is_err());
        let mut invalid = Circuit::new(1);
        invalid.operations.push(Operation::Gate(GateOperation::new(Gate::X, vec![1])));
        assert!(matches!(invalid.to_archive(), Err(ArchiveError::InvalidCircuit(_))));
        let mut bytes = Circuit::new(1).to_archive().unwrap();
        bytes[8] = 1;
        assert!(matches!(Circuit::archive_view(&bytes), Err(ArchiveError::InvalidArchive(_))));

        let mut old = Circuit::new(1);
        old.qci_version = "0.2.0".into();
        let payload = rkyv::to_bytes::<rkyv::rancor::Error>(&old).unwrap();
        let mut old_archive = rkyv::util::AlignedVec::<16>::with_capacity(ARCHIVE_HEADER_LEN + payload.len());
        old_archive.extend_from_slice(&ARCHIVE_MAGIC);
        old_archive.extend_from_slice(&[0_u8; 8]);
        old_archive.extend_from_slice(payload.as_slice());
        assert!(matches!(Circuit::archive_view(&old_archive), Err(ArchiveError::UnsupportedVersion)));
    }
}
