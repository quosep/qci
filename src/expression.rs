//! Typed symbolic expressions for QCI gate parameters.
//!
//! Expressions use a flat node arena rather than recursive boxes. This keeps
//! the representation compact and makes the optional rkyv archive profile
//! finite and predictable.

use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub enum ExpressionType {
    ScalarF64,
    AngleF64Rad,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
enum ExpressionNode {
    Literal { value: f64, value_type: ExpressionType },
    Variable { name: String, value_type: ExpressionType },
    Pi,
    Negate { operand: u32 },
    Add { left: u32, right: u32 },
    Subtract { left: u32, right: u32 },
    Multiply { left: u32, right: u32 },
    Divide { left: u32, right: u32 },
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "archive", derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize))]
pub struct ParameterExpression {
    nodes: Vec<ExpressionNode>,
    root: u32,
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ExpressionError {
    #[error("expression literal must be finite")]
    NonFiniteLiteral,
    #[error("symbol name must not be empty")]
    EmptySymbol,
    #[error("incompatible expression types: {left:?} and {right:?}")]
    TypeMismatch { left: ExpressionType, right: ExpressionType },
    #[error("multiplication requires at least one scalar operand")]
    InvalidMultiplication,
    #[error("division requires a scalar denominator")]
    InvalidDivision,
    #[error("missing parameter binding: {0}")]
    MissingBinding(String),
    #[error("parameter binding must be finite: {0}")]
    NonFiniteBinding(String),
    #[error("division by zero in parameter expression")]
    DivisionByZero,
    #[error("expression result is not finite")]
    NonFiniteResult,
    #[error("expression node reference is out of range")]
    InvalidNodeReference,
}

impl ParameterExpression {
    fn leaf(node: ExpressionNode) -> Self {
        Self { nodes: vec![node], root: 0 }
    }

    pub fn literal(value: f64, value_type: ExpressionType) -> Self {
        Self::leaf(ExpressionNode::Literal { value, value_type })
    }

    pub fn scalar(value: f64) -> Self {
        Self::literal(value, ExpressionType::ScalarF64)
    }

    pub fn angle_radians(value: f64) -> Self {
        Self::literal(value, ExpressionType::AngleF64Rad)
    }

    pub fn variable(name: impl Into<String>, value_type: ExpressionType) -> Self {
        Self::leaf(ExpressionNode::Variable { name: name.into(), value_type })
    }

    pub fn pi() -> Self {
        Self::leaf(ExpressionNode::Pi)
    }

    pub fn negate(value: Self) -> Self {
        let mut nodes = value.nodes;
        let operand = value.root;
        nodes.push(ExpressionNode::Negate { operand });
        let root = (nodes.len() - 1) as u32;
        Self { nodes, root }
    }

    fn binary(left: Self, right: Self, build: impl FnOnce(u32, u32) -> ExpressionNode) -> Self {
        let mut nodes = left.nodes;
        let left_root = left.root;
        let offset = nodes.len() as u32;
        nodes.extend(right.nodes.into_iter().map(|node| Self::shift_node(node, offset)));
        let right_root = offset + right.root;
        nodes.push(build(left_root, right_root));
        let root = (nodes.len() - 1) as u32;
        Self { nodes, root }
    }

    fn shift_node(node: ExpressionNode, offset: u32) -> ExpressionNode {
        match node {
            ExpressionNode::Literal { value, value_type } => ExpressionNode::Literal { value, value_type },
            ExpressionNode::Variable { name, value_type } => ExpressionNode::Variable { name, value_type },
            ExpressionNode::Pi => ExpressionNode::Pi,
            ExpressionNode::Negate { operand } => ExpressionNode::Negate { operand: operand + offset },
            ExpressionNode::Add { left, right } => ExpressionNode::Add { left: left + offset, right: right + offset },
            ExpressionNode::Subtract { left, right } => ExpressionNode::Subtract { left: left + offset, right: right + offset },
            ExpressionNode::Multiply { left, right } => ExpressionNode::Multiply { left: left + offset, right: right + offset },
            ExpressionNode::Divide { left, right } => ExpressionNode::Divide { left: left + offset, right: right + offset },
        }
    }

    pub fn plus(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ExpressionNode::Add { left, right })
    }

    pub fn subtract(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ExpressionNode::Subtract { left, right })
    }

    pub fn multiply(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ExpressionNode::Multiply { left, right })
    }

    pub fn divide(left: Self, right: Self) -> Self {
        Self::binary(left, right, |left, right| ExpressionNode::Divide { left, right })
    }

    pub(crate) fn variable_types(&self) -> Result<Vec<(String, ExpressionType)>, ExpressionError> {
        self.expression_type()?;
        Ok(self.nodes.iter().filter_map(|node| match node {
            ExpressionNode::Variable { name, value_type } => Some((name.clone(), *value_type)),
            _ => None,
        }).collect())
    }

    pub fn expression_type(&self) -> Result<ExpressionType, ExpressionError> {
        self.validate_structure()?;
        self.infer(self.root)
    }

    fn validate_structure(&self) -> Result<(), ExpressionError> {
        if self.nodes.is_empty() || self.root as usize >= self.nodes.len() || self.root as usize != self.nodes.len() - 1 {
            return Err(ExpressionError::InvalidNodeReference);
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let valid = match node {
                ExpressionNode::Negate { operand } => (*operand as usize) < index,
                ExpressionNode::Add { left, right }
                | ExpressionNode::Subtract { left, right }
                | ExpressionNode::Multiply { left, right }
                | ExpressionNode::Divide { left, right } => {
                    (*left as usize) < index && (*right as usize) < index
                }
                ExpressionNode::Literal { .. } | ExpressionNode::Variable { .. } | ExpressionNode::Pi => true,
            };
            if !valid { return Err(ExpressionError::InvalidNodeReference); }
        }
        Ok(())
    }

    fn infer(&self, index: u32) -> Result<ExpressionType, ExpressionError> {
        let node = self.nodes.get(index as usize).ok_or(ExpressionError::InvalidNodeReference)?;
        match node {
            ExpressionNode::Literal { value, value_type } => {
                if !value.is_finite() { return Err(ExpressionError::NonFiniteLiteral); }
                Ok(*value_type)
            }
            ExpressionNode::Variable { name, value_type } => {
                if name.trim().is_empty() { return Err(ExpressionError::EmptySymbol); }
                Ok(*value_type)
            }
            ExpressionNode::Pi => Ok(ExpressionType::AngleF64Rad),
            ExpressionNode::Negate { operand } => self.infer(*operand),
            ExpressionNode::Add { left, right } | ExpressionNode::Subtract { left, right } => {
                let left = self.infer(*left)?;
                let right = self.infer(*right)?;
                if left != right { return Err(ExpressionError::TypeMismatch { left, right }); }
                Ok(left)
            }
            ExpressionNode::Multiply { left, right } => {
                let left = self.infer(*left)?;
                let right = self.infer(*right)?;
                match (left, right) {
                    (ExpressionType::ScalarF64, ty) | (ty, ExpressionType::ScalarF64) => Ok(ty),
                    _ => Err(ExpressionError::InvalidMultiplication),
                }
            }
            ExpressionNode::Divide { left, right } => {
                let left = self.infer(*left)?;
                let right = self.infer(*right)?;
                if right != ExpressionType::ScalarF64 {
                    return Err(ExpressionError::InvalidDivision);
                }
                Ok(left)
            }
        }
    }

    pub fn evaluate(&self, bindings: &HashMap<String, f64>) -> Result<f64, ExpressionError> {
        self.expression_type()?;
        self.evaluate_node(self.root, bindings)
    }

    fn evaluate_node(&self, index: u32, bindings: &HashMap<String, f64>) -> Result<f64, ExpressionError> {
        let node = self.nodes.get(index as usize).ok_or(ExpressionError::InvalidNodeReference)?;
        let value = match node {
            ExpressionNode::Literal { value, .. } => *value,
            ExpressionNode::Variable { name, .. } => {
                let value = *bindings.get(name).ok_or_else(|| ExpressionError::MissingBinding(name.clone()))?;
                if !value.is_finite() { return Err(ExpressionError::NonFiniteBinding(name.clone())); }
                value
            }
            ExpressionNode::Pi => std::f64::consts::PI,
            ExpressionNode::Negate { operand } => -self.evaluate_node(*operand, bindings)?,
            ExpressionNode::Add { left, right } => self.evaluate_node(*left, bindings)? + self.evaluate_node(*right, bindings)?,
            ExpressionNode::Subtract { left, right } => self.evaluate_node(*left, bindings)? - self.evaluate_node(*right, bindings)?,
            ExpressionNode::Multiply { left, right } => self.evaluate_node(*left, bindings)? * self.evaluate_node(*right, bindings)?,
            ExpressionNode::Divide { left, right } => {
                let denominator = self.evaluate_node(*right, bindings)?;
                if denominator == 0.0 { return Err(ExpressionError::DivisionByZero); }
                self.evaluate_node(*left, bindings)? / denominator
            }
        };
        if !value.is_finite() { return Err(ExpressionError::NonFiniteResult); }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_typed_angle_expressions() {
        let theta = ParameterExpression::variable("theta", ExpressionType::AngleF64Rad);
        let scale = ParameterExpression::scalar(2.0);
        let expression = ParameterExpression::plus(
            ParameterExpression::pi(),
            ParameterExpression::multiply(theta, scale),
        );
        assert_eq!(expression.expression_type().unwrap(), ExpressionType::AngleF64Rad);
        let bindings = HashMap::from([("theta".to_owned(), 0.25)]);
        assert!((expression.evaluate(&bindings).unwrap() - (std::f64::consts::PI + 0.5)).abs() < 1e-12);
    }

    #[test]
    fn rejects_invalid_types_and_non_finite_values() {
        let angle = ParameterExpression::angle_radians(1.0);
        let scalar = ParameterExpression::scalar(2.0);
        assert!(matches!(
            ParameterExpression::plus(angle.clone(), scalar.clone()).expression_type(),
            Err(ExpressionError::TypeMismatch { .. })
        ));
        assert!(matches!(
            ParameterExpression::multiply(angle.clone(), angle).expression_type(),
            Err(ExpressionError::InvalidMultiplication)
        ));
        assert!(matches!(
            ParameterExpression::literal(f64::NAN, ExpressionType::ScalarF64).expression_type(),
            Err(ExpressionError::NonFiniteLiteral)
        ));
    }

    #[test]
    fn rejects_missing_bindings_and_division_by_zero() {
        let missing = ParameterExpression::variable("theta", ExpressionType::AngleF64Rad);
        assert!(matches!(missing.evaluate(&HashMap::new()), Err(ExpressionError::MissingBinding(_))));
        let expression = ParameterExpression::divide(
            ParameterExpression::angle_radians(1.0),
            ParameterExpression::scalar(0.0),
        );
        assert!(matches!(expression.evaluate(&HashMap::new()), Err(ExpressionError::DivisionByZero)));
    }
}
