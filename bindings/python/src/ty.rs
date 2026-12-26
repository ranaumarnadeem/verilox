// SPDX-License-Identifier: Apache-2.0
use pyo3::prelude::*;
use pyo3::types::PyDict;
use verilox::elab::{Base, Ty, Value};

use crate::total_width;

/// A data type with its dimensions as numbers.
#[pyclass(module = "verilox", frozen)]
pub struct Type {
    ty: Ty,
}

/// A member of a structure or union.
#[pyclass(module = "verilox", frozen, get_all)]
pub struct Member {
    name: String,
    lsb: u32,
    data_type: Py<Type>,
}

impl From<&Ty> for Type {
    fn from(ty: &Ty) -> Type {
        Type { ty: ty.clone() }
    }
}

#[pymethods]
impl Type {
    #[getter]
    fn kind(&self) -> &'static str {
        match self.ty.base {
            Base::Logic => "logic",
            Base::Bit => "bit",
            Base::Reg => "reg",
            Base::Byte => "byte",
            Base::Shortint => "shortint",
            Base::Int => "int",
            Base::Longint => "longint",
            Base::Integer => "integer",
            Base::Time => "time",
            Base::Real => "real",
            Base::Shortreal => "shortreal",
            Base::String => "string",
            Base::Struct => "struct",
            Base::Union => "union",
            Base::Enum => "enum",
            _ => "other",
        }
    }

    /// The name of the typedef.
    #[getter]
    fn name(&self) -> Option<String> {
        self.ty.name.clone()
    }

    #[getter]
    fn signed(&self) -> bool {
        self.ty.signed
    }

    /// Holds x and z.
    #[getter]
    fn four_state(&self) -> bool {
        self.ty.four_state
    }

    #[getter]
    fn width(&self) -> u32 {
        total_width(&self.ty)
    }

    #[getter]
    fn packed(&self) -> Vec<(i64, i64)> {
        self.ty.packed.clone()
    }

    #[getter]
    fn unpacked(&self) -> Vec<(i64, i64)> {
        self.ty.unpacked.clone()
    }

    /// Members of a structure or union, in the order of the declaration.
    #[getter]
    fn members(&self, py: Python<'_>) -> PyResult<Vec<Member>> {
        let members = self.ty.members.iter();
        members
            .map(|m| {
                Ok(Member {
                    name: m.name.clone(),
                    lsb: m.offset,
                    data_type: Py::new(py, Type::from(&m.ty))?,
                })
            })
            .collect()
    }

    /// Constants of an enumeration and their values, in the order of the
    /// declaration.
    #[getter]
    fn enum_values<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let values = PyDict::new(py);
        for (name, v) in self.ty.enum_values.iter() {
            values.set_item(name, Value::Logic(v.clone()).display())?;
        }
        Ok(values)
    }

    fn __str__(&self) -> String {
        self.ty.display()
    }

    fn __repr__(&self) -> String {
        format!("<Type {}>", self.ty.display())
    }
}

#[pymethods]
impl Member {
    fn __repr__(&self) -> String {
        format!(
            "<Member {} {}>",
            self.name,
            self.data_type.get().ty.display()
        )
    }
}
