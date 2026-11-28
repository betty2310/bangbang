//! The template tables of the game client (`server/combat_data.py`).
//!
//! The tables are static data: skills, buffs, tank levels, NPCs. The Python server
//! reads them from SQLite and applies the World Boss changes to them. The caller
//! passes the rows that result to `Tables::load`, so this module has no database
//! access and the two engines read the same rows. A value is text, as in SQLite; the
//! caller converts it with `Row::int` or `Row::decimal`.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// The client keeps the last row for an ID in these tables (`HashMap.put` in the XML
/// order). In all other tables, two rows for one key are an error.
const LAST_ROW_WINS: [&str; 2] = ["SkillTemplate_table.xml", "BulletExhibit_table.xml"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableError {
    /// The table is not loaded.
    MissingTable(String),
    /// No row has the keys.
    MissingRow(String),
    /// Two or more rows have the keys, in a table for which that is not permitted.
    AmbiguousRow(String),
    /// A field that the caller needs is absent, or its text is not an integer.
    InvalidField(String),
}

/// One row: the fields that have a value, in the order of the table columns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    fields: Vec<(Arc<str>, Box<str>)>,
}

impl Row {
    /// `row.get(field)`.
    pub fn get(&self, field: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(name, _)| **name == *field)
            .map(|(_, value)| &**value)
    }

    /// `row[field] = value`: a new field goes to the end, as in a Python dict.
    pub fn set(&mut self, field: &str, value: &str) {
        match self.fields.iter_mut().find(|(name, _)| **name == *field) {
            Some((_, current)) => *current = value.into(),
            None => self.fields.push((field.into(), value.into())),
        }
    }

    /// The fields in the order of `dict.items()`.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        self.fields.iter().map(|(name, value)| (&**name, &**value))
    }

    /// `int(row[field])`.
    pub fn int(&self, field: &str) -> Result<i64, TableError> {
        self.get(field)
            .and_then(parse_int)
            .ok_or_else(|| TableError::InvalidField(field.to_string()))
    }

    /// `int(row.get(field, default))`.
    pub fn int_or(&self, field: &str, default: i64) -> Result<i64, TableError> {
        match self.get(field) {
            Some(text) => parse_int(text).ok_or_else(|| TableError::InvalidField(field.to_string())),
            None => Ok(default),
        }
    }

    /// `D(row[field])`.
    #[cfg(feature = "decimal")]
    pub fn decimal(&self, field: &str) -> Result<crate::decimal::Decimal, TableError> {
        self.get(field)
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| TableError::InvalidField(field.to_string()))
    }
}

/// `int(text)` of Python for the forms that the tables have: decimal digits with an
/// optional sign and spaces around. `None` for all other text.
pub fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim_matches(|character: char| character.is_ascii_whitespace());
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

type Index = HashMap<Box<str>, Vec<u32>>;

#[derive(Debug)]
struct Table {
    rows: Vec<Row>,
    /// One index for each field name, made at the first lookup with that field.
    indexes: HashMap<Arc<str>, OnceLock<Index>>,
}

impl Table {
    fn new(rows: Vec<Vec<(String, String)>>) -> Self {
        let mut names: HashMap<String, Arc<str>> = HashMap::new();
        let rows: Vec<Row> = rows
            .into_iter()
            .map(|row| Row {
                fields: row
                    .into_iter()
                    .map(|(name, value)| {
                        let name = names
                            .entry(name)
                            .or_insert_with_key(|name| name.as_str().into())
                            .clone();
                        (name, value.into_boxed_str())
                    })
                    .collect(),
            })
            .collect();
        let indexes = names.into_values().map(|name| (name, OnceLock::new())).collect();
        Table { rows, indexes }
    }

    /// The rows that have all the keys, in the order of the table.
    fn matches(&self, keys: &[(&str, &str)]) -> Vec<&Row> {
        let has_keys = |row: &&Row| keys.iter().all(|(field, value)| row.get(field) == Some(*value));
        let Some((field, value)) = keys.first() else {
            return self.rows.iter().collect();
        };
        let Some(index) = self.indexes.get(*field) else {
            // No row has this field.
            return Vec::new();
        };
        let index = index.get_or_init(|| {
            let mut index = Index::new();
            for (position, row) in self.rows.iter().enumerate() {
                if let Some(value) = row.get(field) {
                    index.entry(value.into()).or_default().push(position as u32);
                }
            }
            index
        });
        let positions = index.get(*value).map_or(&[][..], Vec::as_slice);
        positions
            .iter()
            .map(|position| &self.rows[*position as usize])
            .filter(has_keys)
            .collect()
    }
}

/// The loaded tables. Many arenas can read one `Tables` at the same time.
#[derive(Debug, Default)]
pub struct Tables {
    tables: HashMap<String, Table>,
}

impl Tables {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads or replaces a table. Each row has its fields in the column order, without
    /// the fields that have no value.
    pub fn load(&mut self, filename: &str, rows: Vec<Vec<(String, String)>>) {
        self.tables.insert(filename.to_string(), Table::new(rows));
    }

    pub fn is_loaded(&self, filename: &str) -> bool {
        self.tables.contains_key(filename)
    }

    /// `table_row(filename, **keys)`: the row that has all the keys. A key value is
    /// the text of the number, as `str(value)` in Python.
    pub fn row(&self, filename: &str, keys: &[(&str, &str)]) -> Result<&Row, TableError> {
        let table = self
            .tables
            .get(filename)
            .ok_or_else(|| TableError::MissingTable(filename.to_string()))?;
        let matches = table.matches(keys);
        let describe = || format!("{filename}: {keys:?}");
        match matches.as_slice() {
            [] => Err(TableError::MissingRow(describe())),
            [row] => Ok(row),
            [.., last] if LAST_ROW_WINS.contains(&filename) => Ok(last),
            _ => Err(TableError::AmbiguousRow(describe())),
        }
    }

    /// `table_row(filename, field=id)`.
    pub fn row_by_id(&self, filename: &str, field: &str, id: i64) -> Result<&Row, TableError> {
        self.row(filename, &[(field, &id.to_string())])
    }

    /// `tank_stats(tank_id, level, strength)`: the stats of a tank at a level, with the
    /// bonus of its strengthening level.
    pub fn tank_stats(&self, tank_id: i64, level: i64, strength: i64) -> Result<Row, TableError> {
        let (tank, level) = (tank_id.to_string(), level.to_string());
        let mut stats = self
            .row("TankUpTemplate_table.xml", &[("nLevel", &level), ("nTankId", &tank)])?
            .clone();
        if strength != 0 {
            let strength = strength.to_string();
            let keys = [
                ("nLevel", strength.as_str()),
                ("nTankId", tank.as_str()),
                ("nTankLevel", level.as_str()),
            ];
            let row = self.row("TankStrengthenTemplate_table.xml", &keys)?;
            // The client adds the row of the current strengthening level only.
            for (stat, bonus) in [
                ("iHp", "nHpValue"),
                ("iAttack", "nAttackValue"),
                ("iEgAtk", "nAttackValue"),
            ] {
                let total = stats.int_or(stat, 0)? + row.int_or(bonus, 0)?;
                stats.set(stat, &total.to_string());
            }
        }
        Ok(stats)
    }

    /// `active_buff_effect_types(templates)`: the effect types of some buff templates,
    /// in ascending order and without duplicates.
    pub fn buff_effect_types(&self, templates: &[i64]) -> Result<Vec<i64>, TableError> {
        let mut types = Vec::with_capacity(templates.len());
        for template in templates {
            types.push(
                self.row_by_id("BuffTemplate_table.xml", "nBuffId", *template)?
                    .int("nEffectType")?,
            );
        }
        types.sort_unstable();
        types.dedup();
        Ok(types)
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::{Row, TableError};
    use pyo3::exceptions::PyValueError;
    use pyo3::prelude::*;

    /// `combat_data.py` raises `ValueError` for each of these errors.
    pub fn error(error: TableError) -> PyErr {
        PyValueError::new_err(match error {
            TableError::MissingTable(what) => format!("Missing template source {what}"),
            TableError::MissingRow(what) => format!("Missing battle template {what}"),
            TableError::AmbiguousRow(what) => format!("Ambiguous battle template {what}"),
            TableError::InvalidField(what) => format!("Invalid template field {what}"),
        })
    }

    type Fields = Vec<(String, String)>;

    fn fields(row: &Row) -> Fields {
        row.fields()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[pyclass(name = "Tables", module = "bb_engine")]
    pub struct PyTables {
        /// An arena keeps a reference to the tables that it started with.
        pub(crate) inner: std::sync::Arc<super::Tables>,
    }

    #[pymethods]
    impl PyTables {
        #[new]
        fn new() -> Self {
            PyTables {
                inner: std::sync::Arc::new(super::Tables::new()),
            }
        }

        /// `rows` is `[list(row.items()) for row in rows]`.
        fn load(&mut self, filename: &str, rows: Vec<Fields>) -> PyResult<()> {
            let Some(tables) = std::sync::Arc::get_mut(&mut self.inner) else {
                return Err(PyValueError::new_err(
                    "An arena uses these tables; load all tables first",
                ));
            };
            tables.load(filename, rows);
            Ok(())
        }

        /// The row as a list of `(field, value)`, for `table_row(filename, **keys)`.
        /// `keys` is a list of `(field, str(value))`.
        fn row(&self, filename: &str, keys: Vec<(String, String)>) -> PyResult<Fields> {
            let keys: Vec<(&str, &str)> = keys
                .iter()
                .map(|(field, value)| (field.as_str(), value.as_str()))
                .collect();
            Ok(fields(self.inner.row(filename, &keys).map_err(error)?))
        }

        #[pyo3(signature = (tank_id, level, strength=0))]
        fn tank_stats(&self, tank_id: i64, level: i64, strength: i64) -> PyResult<Fields> {
            Ok(fields(&self.inner.tank_stats(tank_id, level, strength).map_err(error)?))
        }

        fn buff_effect_types(&self, templates: Vec<i64>) -> PyResult<Vec<i64>> {
            self.inner.buff_effect_types(&templates).map_err(error)
        }
    }

    /// `int(text)`, or `None` when the engine does not read the text as an integer.
    #[pyfunction]
    fn table_int(text: &str) -> Option<i64> {
        super::parse_int(text)
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_function(wrap_pyfunction!(table_int, m)?)?;
        m.add_class::<PyTables>()
    }
}
