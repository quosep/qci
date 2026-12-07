//! Typed symbolic expressions for QCI gate parameters.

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
pub enum ParameterExpression {
    Literal { value: f64, value_type: ExpressionType },
    Variable { name: String, value_type: ExpressionType },
    Pi,
    Negate(Box<ParameterExpression>),
    Add(Box<ParameterExpression>, Box<ParameterExpression>),
    Subtract(Box<ParameterExpression>, Box<ParameterExpression>),
    Multiply(Box<ParameterExpression>, Box<ParameterExpression>),
    Divide(Box<ParameterExpression>, Box<ParameterExpression>),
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
}

impl ParameterExpression {
    pub fn literal(value: f64, value_type: ExpressionType) -> Self {
        Self::Literal { value, value_type }
    }

    pub fn scalar(value: f64) -> Self {
        Self::literal(value, ExpressionType::ScalarF64)
    }

    pub fn angle_radians(value: f64) -> Self {
        Self::literal(value, ExpressionType::AngleF64Rad)
    }

    pub fn variable(name: impl Into<String>, value_type: ExpressionType) -> Self {
        Self::Variable { name: name.into(), value_type }
    }

    pub fn pi() -> Self {
        Self::Pi
    }

    pub fn negate(value: Self) -> Self {
        Self::Negate(Box::new(value))
    }

    pub fn add(left: Self, right: Self) -> Self {
        Self::Add(Box::new(left), Box::new(right))
    }

    pub fn subtract(left: Self, right: Self) -> Self {
        Self::Subtract(Box::new(left), Box::new(right))
    }

    pub fn multiply(left: Self, right: Self) -> Self {
        Self::Multiply(Box::new(left), Box::new(right))
    }

    pub fn divide(left: Self, right: Self) -> Self {
        Self::Divide(Box::new(left), Box::new(right))
    }

    pub fn expression_type(&self) -> Result<ExpressionType, ExpressionError> {
        match self {
            Self::Literal { value, value_type } => {
                if !value.is_finite() { return Err(ExpressionError::NonFiniteLiteral); }
                Ok(*value_type)
            }
            Self::Variable { name, value_type } => {
                if name.trim().is_empty() { return Err(ExpressionError::EmptySymbol); }
                Ok(*value_type)
            }
            Self::Pi => Ok(ExpressionType::AngleF64Rad),
            Self::Negate(value) => value.expression_type(),
            Self::Add(left, right) | Self::Subtract(left, right) => {
                let left = left.expression_type()?;
                let right = right.expression_type()?;
                if left != right { return Err(ExpressionError::TypeMismatch { left, right }); }
                Ok(left)
            }
            Self::Multiply(left, right) => {
                let left = left.expression_type()?;
                let right = right.expression_type()?;
                match (left, right) {
                    (ExpressionType::ScalarF64, ty) | (ty, ExpressionType::ScalarF64) => Ok(ty),
                    _ => Err(ExpressionError::InvalidMultiplication),
                }
            }
            Self::Divide(left, right) => {
                let left = left.expression_type()?;
                let right = right.expression_type()?;
                if right != ExpressionType::ScalarF64 {
                    return Err(ExpressionError::InvalidDivision);
                }
                Ok(left)
            }
        }
    }

    pub fn evaluate(&self, bindings: &HashMap<String, f64>) -> Result<f64, ExpressionError> {
        let value = match self {
            Self::Literal { value, .. } => *value,
            Self::Variable { name, .. } => {
                let value = *bindings.get(name).ok_or_else(|| ExpressionError::MissingBinding(name.clone()))?;
                if !value.is_finite() { return Err(ExpressionError::NonFiniteBinding(name.clone())); }
                value
            }
            Self::Pi => std::f64::consts::PI,
            Self::Negate(value) => -value.evaluate(bindings)?,
            Self::Add(left, right) => left.evaluate(bindings)? + right.evaluate(bindings)?,
            Self::Subtract(left, right) => left.evaluate(bindings)? - right.evaluate(bindings)?,
            Self::Multiply(left, right) => left.evaluate(bindings)? * right.evaluate(bindings)?,
            Self::Divide(left, right) => {
                let denominator = right.evaluate(bindings)?;
                if denominator == 0.0 { return Err(ExpressionError::DivisionByZero); }
                left.evaluate(bindings)? / denominator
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
        let expression = ParameterExpression::add(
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
            ParameterExpression::add(angle.clone(), scalar.clone()).expression_type(),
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
