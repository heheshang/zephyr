use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde_json::Value;

use crate::constant::CALCULATOR_TOOL_NAME;
use crate::{agent::context::ExecutionContext, tool::Tool};

pub struct CalculatorTool;

#[async_trait::async_trait]
impl Tool for CalculatorTool {
    fn name(&self) -> &str {
        CALCULATOR_TOOL_NAME
    }

    fn description(&self) -> &str {
        "Perform basic arithmetic operations: add (+), subtract (-), multiply (*), divide (/); and power (^)."
    }

    fn parameters(&self) -> Value {
        serde_json::to_value(schema_for!(CalculatorArgs))
            .expect("Failed to serialize CalculatorArgs schema")
    }

    async fn execute(
        &self,
        args_json: &str,
        _context: &ExecutionContext,
    ) -> anyhow::Result<String> {
        let args: CalculatorArgs = serde_json::from_str(args_json)?;
        let result = calculator(&args.operator, args.first_number, args.second_number);
        match result {
            Ok(value) => Ok(value.to_string()),
            Err(err) => Ok(format!("Error: {err}")),
        }
    }
}

#[derive(Deserialize, Debug, JsonSchema)]
pub struct CalculatorArgs {
    /// One of: "+", "-", "*", "/", "^" (power: first_number raised to second_number)
    pub operator: String,
    pub first_number: f64,
    pub second_number: f64,
}

pub fn calculator(
    operator: &str,
    first_number: f64,
    second_number: f64,
) -> anyhow::Result<f64, String> {
    match operator {
        "add" | "+" => Ok(first_number + second_number),
        "subtract" | "-" => Ok(first_number - second_number),
        "multiply" | "*" => Ok(first_number * second_number),
        "divide" | "/" => {
            if second_number == 0.0 {
                Err("Cannot divide by zero".to_string())
            } else {
                Ok(first_number / second_number)
            }
        }
        "^" => Ok(first_number.powf(second_number)),
        other => Err(format!("Unsupported operator: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::calculator;

    /// 幂运算不是异或。
    ///
    /// `^` 在多数语言里是按位异或，但这里被显式定义为幂运算——
    /// 模型生成 `"^"` 时表达的是「甲的几次方」，写成异或会静默给出
    /// 一个完全不同的数（例如 `2^3` 异或是 `1`，幂运算是 `8`）。
    #[test]
    fn power_operator_is_exponentiation_not_xor() {
        let result = calculator("^", 2.0, 3.0).unwrap();
        assert_eq!(result, 8.0, "2^3 必须是 8（幂），异或会得到 1");

        // 另一个能区分两者的例子：9 XOR 10 = 3，而 9^10（幂）= 3486784401。
        let result = calculator("^", 9.0, 10.0).unwrap();
        assert_eq!(result, 9.0f64.powf(10.0));
        assert_ne!(result, 3.0, "异或结果 3 说明实现退化成按位异或");
    }

    #[test]
    fn power_supports_fractional_exponents() {
        let result = calculator("^", 9.0, 0.5).unwrap();
        assert!((result - 3.0).abs() < 1e-9, "9^0.5 应当是 3");
    }

    #[test]
    fn supports_symbol_and_word_operators() {
        assert_eq!(calculator("+", 2.0, 3.0).unwrap(), 5.0);
        assert_eq!(calculator("add", 2.0, 3.0).unwrap(), 5.0);
        assert_eq!(calculator("-", 9.0, 4.0).unwrap(), 5.0);
        assert_eq!(calculator("subtract", 9.0, 4.0).unwrap(), 5.0);
        assert_eq!(calculator("*", 3.0, 4.0).unwrap(), 12.0);
        assert_eq!(calculator("multiply", 3.0, 4.0).unwrap(), 12.0);
        assert_eq!(calculator("/", 10.0, 4.0).unwrap(), 2.5);
        assert_eq!(calculator("divide", 10.0, 4.0).unwrap(), 2.5);
    }

    /// 除零必须是错误而不是 `inf` / `NaN`。
    ///
    /// 结果字符串会直接回给模型；`inf` 会让模型把后续推理建立在
    /// 无穷大上，而 `0/0` 得到的 `NaN` 更糟——任何比较都是 false。
    #[test]
    fn division_by_zero_is_rejected() {
        let error = calculator("/", 1.0, 0.0).unwrap_err();
        assert_eq!(error, "Cannot divide by zero");

        let error = calculator("divide", -5.0, 0.0).unwrap_err();
        assert_eq!(error, "Cannot divide by zero");
    }

    #[test]
    fn unsupported_operator_is_rejected_with_the_offending_value() {
        let error = calculator("%", 5.0, 3.0).unwrap_err();
        assert!(error.contains("Unsupported operator"), "实际错误: {error}");
        assert!(
            error.contains('%'),
            "错误信息里应回显不被支持的运算符: {error}"
        );

        // 大小写敏感：模型偶尔会生成 "ADD"，静默接受会让算式含义漂移。
        assert!(calculator("ADD", 1.0, 2.0).is_err());
    }
}
