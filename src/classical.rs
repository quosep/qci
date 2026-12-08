//! Boolean expressions over QCI classical-register bits.
//!
//! Expressions use a flat node arena so they remain compact and archive-friendly.

use thiserror::Error;

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
enum ClassicalNode {
    Literal(bool),
    Bit(u32),
    SliceEquals { bits: Vec<u32>, value: u64 },
    Not { operand: u32 },
    And { left: u32, right: u32 },
    Or { left: u32, right: u32 },
    Xor { left: u32, right: u32 },
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct ClassicalExpression {
    nodes: Vec<ClassicalNode>,
    root: u32,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ClassicalExpressionError {
    #[error("classical expression node reference is invalid")]
    InvalidNodeReference,
    #[error("classical bit index {0} is outside the supplied register")]
    BitOutOfRange(u32),
    #[error("classical bit slice must not be empty")]
    EmptySlice,
    #[error("classical bit slice contains duplicate bit {0}")]
    DuplicateSliceBit(u32),
    #[error("classical slice comparison value does not fit its width")]
    SliceValueOutOfRange,
}

impl ClassicalExpression {
    fn leaf(node: ClassicalNode) -> Self {
        Self { nodes: vec![node], root: 0 }
    }

    /// Creates a boolean literal.
    pub fn literal(value: bool) -> Self {
        Self::leaf(ClassicalNode::Literal(value))
    }

    /// Reads one classical-register bit.
    pub fn bit(index: u32) -> Self {
        Self::leaf(ClassicalNode::Bit(index))
    }

    /// Compares a little-endian classical bit slice with an unsigned value.
    /// The first bit in the slice is the least-significant bit.
    pub fn slice_equals(bits: Vec<u32>, value: u64) -> Self {
        Self::leaf(ClassicalNode::SliceEquals { bits, value })
    }

    /// Negates a boolean expression.
    pub fn logical_not(value: Self) -> Self {
        let mut nodes = value.nodes;
        let operand = value.root;
        nodes.push(ClassicalNode::Not { operand });
        let root = (nodes.len() - 1) as u32;
        Self { nodes, root }
    }

    fn binary(
        left: Self,
        right: Self,
        build: impl FnOnce(u32, u32) -> ClassicalNode,
    ) -> Self {
        let mut nodes = left.nodes;
        let left_root = left.root;
        let offset = nodes.len() as u32;
        nodes.extend(
            right
                .nodes
                .into_iter()
                .map(|node| Self::shift_node(node, offset)),
        );
        let right_root = offset + right.root;
        nodes.push(build(left_root, right_root));
        let root = (nodes.len() - 1) as u32;
        Self { nodes, root }
    }

    fn shift_node(node: ClassicalNode, offset: u32) -> ClassicalNode {
        match node {
            ClassicalNode::Literal(value) => ClassicalNode::Literal(value),
            ClassicalNode::Bit(index) => ClassicalNode::Bit(index),
            ClassicalNode::SliceEquals { bits, value } => {
                ClassicalNode::SliceEquals { bits, value }
            },
            ClassicalNode::Not { operand } => ClassicalNode::Not {
                operand: operand + offset,
            },
            ClassicalNode::And { left, right } => ClassicalNode::And {
                left: left + offset,
                right: right + offset,
            },
            ClassicalNode::Or { left, right } => ClassicalNode::Or {
                left: left + offset,
                right: right + offset,
            },
            ClassicalNode::Xor { left, right } => ClassicalNode::Xor {
                left: left + offset,
                right: right + offset,
            },
        }
    }

    /// Logical conjunction.
    pub fn and(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ClassicalNode::And { left, right })
    }

    /// Logical disjunction.
    pub fn or(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ClassicalNode::Or { left, right })
    }

    /// Logical exclusive-or.
    pub fn xor(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ClassicalNode::Xor { left, right })
    }

    pub(crate) fn validate_structure(&self) -> Result<(), ClassicalExpressionError> {
        if self.nodes.is_empty()
            || self.root as usize >= self.nodes.len()
            || self.root as usize != self.nodes.len() - 1
        {
            return Err(ClassicalExpressionError::InvalidNodeReference);
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let valid = match node {
                ClassicalNode::Not { operand } => (*operand as usize) < index,
                ClassicalNode::And { left, right }
                | ClassicalNode::Or { left, right }
                | ClassicalNode::Xor { left, right } => {
                    (*left as usize) < index && (*right as usize) < index
                }
                ClassicalNode::SliceEquals { bits, value } => {
                    if bits.is_empty() {
                        return Err(ClassicalExpressionError::EmptySlice);
                    }
                    let mut seen = std::collections::HashSet::new();
                    for bit in bits {
                        if !seen.insert(*bit) {
                            return Err(ClassicalExpressionError::DuplicateSliceBit(*bit));
                        }
                    }
                    if bits.len() < 64 && (*value >> bits.len()) != 0 {
                        return Err(ClassicalExpressionError::SliceValueOutOfRange);
                    }
                    true
                }
                ClassicalNode::Literal(_) | ClassicalNode::Bit(_) => true,
            };
            if !valid {
                return Err(ClassicalExpressionError::InvalidNodeReference);
            }
        }
        Ok(())
    }

    pub(crate) fn referenced_bits(
        &self,
    ) -> Result<Vec<u32>, ClassicalExpressionError> {
        self.validate_structure()?;
        let mut referenced = Vec::new();
        for node in &self.nodes {
            match node {
                ClassicalNode::Bit(index) => referenced.push(*index),
                ClassicalNode::SliceEquals { bits, .. } => referenced.extend(bits.iter().copied()),
                _ => {}
            }
        }
        Ok(referenced)
    }

    /// Evaluates the expression against a classical register.
    pub fn evaluate(&self, classical_bits: &[bool]) -> Result<bool, ClassicalExpressionError> {
        self.validate_structure()?;
        self.evaluate_node(self.root, classical_bits)
    }

    fn evaluate_node(
        &self,
        index: u32,
        classical_bits: &[bool],
    ) -> Result<bool, ClassicalExpressionError> {
        let node = self
            .nodes
            .get(index as usize)
            .ok_or(ClassicalExpressionError::InvalidNodeReference)?;
        match node {
            ClassicalNode::Literal(value) => Ok(*value),
            ClassicalNode::Bit(bit) => classical_bits
                .get(*bit as usize)
                .copied()
                .ok_or(ClassicalExpressionError::BitOutOfRange(*bit)),
            ClassicalNode::SliceEquals { bits, value } => {
                for (offset, bit) in bits.iter().enumerate() {
                    let actual = classical_bits
                        .get(*bit as usize)
                        .copied()
                        .ok_or(ClassicalExpressionError::BitOutOfRange(*bit))?;
                    let expected = offset < 64 && (value & (1_u64 << offset)) != 0;
                    if actual != expected {
                        return Ok(false);
                    }
                }
                Ok(true)
            },
            ClassicalNode::Not { operand } => {
                Ok(!self.evaluate_node(*operand, classical_bits)?)
            }
            ClassicalNode::And { left, right } => Ok(
                self.evaluate_node(*left, classical_bits)?
                    && self.evaluate_node(*right, classical_bits)?,
            ),
            ClassicalNode::Or { left, right } => Ok(
                self.evaluate_node(*left, classical_bits)?
                    || self.evaluate_node(*right, classical_bits)?,
            ),
            ClassicalNode::Xor { left, right } => Ok(
                self.evaluate_node(*left, classical_bits)?
                    ^ self.evaluate_node(*right, classical_bits)?,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_composed_boolean_expressions() {
        let expression = ClassicalExpression::and(
            ClassicalExpression::bit(0),
            ClassicalExpression::logical_not(ClassicalExpression::bit(1)),
        );
        assert!(expression.evaluate(&[true, false]).unwrap());
        assert!(!expression.evaluate(&[true, true]).unwrap());
        assert!(!expression.evaluate(&[false, false]).unwrap());
    }

    #[test]
    fn evaluates_or_and_xor() {
        let left = ClassicalExpression::bit(0);
        let right = ClassicalExpression::bit(1);
        assert!(ClassicalExpression::or(left.clone(), right.clone())
            .evaluate(&[false, true])
            .unwrap());
        assert!(ClassicalExpression::xor(left, right)
            .evaluate(&[true, false])
            .unwrap());
    }

    #[test]
    fn compares_little_endian_classical_slices() {
        let expression = ClassicalExpression::slice_equals(vec![0, 1, 2], 5);
        assert!(expression.evaluate(&[true, false, true]).unwrap());
        assert!(!expression.evaluate(&[false, true, true]).unwrap());
    }

    #[test]
    fn rejects_invalid_slice_definitions() {
        assert_eq!(
            ClassicalExpression::slice_equals(vec![], 0).evaluate(&[]),
            Err(ClassicalExpressionError::EmptySlice)
        );
        assert_eq!(
            ClassicalExpression::slice_equals(vec![0, 0], 0).evaluate(&[false]),
            Err(ClassicalExpressionError::DuplicateSliceBit(0))
        );
        assert_eq!(
            ClassicalExpression::slice_equals(vec![0, 1], 4).evaluate(&[false, false]),
            Err(ClassicalExpressionError::SliceValueOutOfRange)
        );
    }

    #[test]
    fn rejects_out_of_range_bits() {
        assert_eq!(
            ClassicalExpression::bit(2).evaluate(&[false]),
            Err(ClassicalExpressionError::BitOutOfRange(2))
        );
    }
}
