@0xd8b6f20a9c43e751;

# QCI Cap'n Proto interchange schema; compatibility follows the QCI component SemVer.
# This is an encoding of the normative QCI semantics, not a second IR.
# Operation order is the order of entries in Circuit.operations.

struct Circuit {
  qciVersion @0 :Text;
  numQubits @1 :UInt32;
  numClbits @2 :UInt32;
  requiredFeatures @3 :List(Text);
  optionalFeatures @4 :List(Text);
  operations @5 :List(Operation);
  blocks @6 :List(OperationBlock);
}

struct Operation {
  union {
    gate @0 :GateOperation;
    measure @1 :Measure;
    reset @2 :Reset;
    barrier @3 :Barrier;
    ifElse @4 :IfElse;
  }
}

struct GateOperation {
  # Null means no operation ID; an empty string is a present, empty ID.
  opId @0 :Text;
  gate @1 :Gate;
  targets @2 :List(UInt32);
  params @3 :List(Parameter);
  controls @4 :List(Control);
  # Canonical numeric-or-symbolic parameters; mutually exclusive with legacy params.
  parameterValues @5 :List(ParameterValue);
}

struct ParameterValue {
  union {
    numeric @0 :Parameter;
    expression @1 :ParameterExpression;
  }
}

struct ParameterExpression {
  union {
    literal @0 :TypedLiteral;
    variable @1 :Variable;
    pi @2 :Void;
    negate @3 :UnaryExpression;
    add @4 :BinaryExpression;
    subtract @5 :BinaryExpression;
    multiply @6 :BinaryExpression;
    divide @7 :BinaryExpression;
  }
}

struct TypedLiteral {
  value @0 :Float64;
  valueType @1 :ExpressionType;
}

struct Variable {
  name @0 :Text;
  valueType @1 :ExpressionType;
}

struct UnaryExpression {
  operand @0 :ParameterExpression;
}

struct BinaryExpression {
  left @0 :ParameterExpression;
  right @1 :ParameterExpression;
}

enum ExpressionType {
  scalarF64 @0;
  angleF64Rad @1;
}

enum Gate {
  i @0;
  x @1;
  y @2;
  z @3;
  h @4;
  s @5;
  sdg @6;
  t @7;
  tdg @8;
  rx @9;
  ry @10;
  rz @11;
  cz @12;
  swap @13;
}

struct Parameter {
  parameterType @0 :ParameterType;
  value @1 :Float64;
}

enum ParameterType {
  angleF64Rad @0;
}

struct Control {
  qubit @0 :UInt32;
  # true is a positive control; false is a negative control.
  value @1 :Bool;
}

struct Measure {
  qubit @0 :UInt32;
  target @1 :UInt32;
  opId @2 :Text;
}

struct Reset {
  qubit @0 :UInt32;
  opId @1 :Text;
}

struct Barrier {
  # An empty list retains QCI's all-declared-qubits barrier semantics.
  qubits @0 :List(UInt32);
  opId @1 :Text;
}

# Structured classical control. Branch bodies are ordinary ordered QCI operations.
struct IfElse {
  condition @0 :ClassicalExpression;
  thenBlock @1 :UInt32;
  hasElseBlock @2 :Bool;
  elseBlock @3 :UInt32;
  # Null means no operation ID; an empty string is a present, empty ID.
  opId @4 :Text;
}

struct OperationBlock {
  operations @0 :List(Operation);
}

# Boolean expressions read the current classical register at execution time.
# Nodes form a flat arena; operands refer only to earlier node indices.
struct ClassicalExpression {
  nodes @0 :List(ClassicalExpressionNode);
  root @1 :UInt32;
}

struct ClassicalExpressionNode {
  union {
    literal @0 :Bool;
    bit @1 :UInt32;
    sliceEquals @2 :ClassicalSliceEquals;
    logicalNot @3 :UInt32;
    logicalAnd @4 :BinaryBooleanExpression;
    logicalOr @5 :BinaryBooleanExpression;
    logicalXor @6 :BinaryBooleanExpression;
  }
}

struct ClassicalSliceEquals {
  bits @0 :List(UInt32);
  value @1 :UInt64;
}

struct BinaryBooleanExpression {
  left @0 :UInt32;
  right @1 :UInt32;
}
