//! Battle packets: the wire format that the game client reads.
//!
//! This module replaces the encoders of `server/combat_protocol.py`, the frame of
//! `sixcube_server._frame`, and the `struct.pack` and `struct.unpack_from` calls of
//! the battle code. All numbers are little endian, as with the `<` formats of Python.
//! Each function gives the same bytes as the Python function with the same name.

/// The message ID of a scene update (`combat_protocol.scene`).
pub const SCENE: u16 = 1564;
/// The message ID of `NotifyStopMove` (`combat_protocol.stop_move`).
pub const STOP_MOVE: u16 = 1554;
/// The size of one move record of a scene update (`<IhhhBB`).
const MOVE_SIZE: usize = 12;
/// `MOVE_SERVER`: a position that the server sets, used for teleports and stops.
const MOVE_SERVER: u8 = 5;
/// The direction value that means no direction.
const DIRECTION_NONE: u8 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    /// A value that does not fit in its field. Python raises `struct.error`.
    OutOfRange,
    /// A buffer that is too short for the fields to read.
    Truncated,
}

/// A packet before framing: the message ID and the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub id: u16,
    pub body: Vec<u8>,
}

/// Writes little endian fields, as `struct.pack('<...')`.
#[derive(Clone, Debug, Default)]
pub struct Writer {
    bytes: Vec<u8>,
}

macro_rules! write_fields {
    ($($name:ident: $type:ty),*) => {$(
        pub fn $name(&mut self, value: $type) -> &mut Self {
            self.bytes.extend_from_slice(&value.to_le_bytes());
            self
        }
    )*};
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    write_fields!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f64: f64);

    /// The `f` format: the nearest 32-bit float.
    pub fn f32(&mut self, value: f64) -> Result<&mut Self, ProtocolError> {
        let narrow = value as f32;
        if narrow.is_infinite() && value.is_finite() {
            return Err(ProtocolError::OutOfRange);
        }
        self.bytes.extend_from_slice(&narrow.to_le_bytes());
        Ok(self)
    }

    /// `struct.pack('<h', round(value))`: a map coordinate.
    pub fn coordinate(&mut self, value: f64) -> Result<&mut Self, ProtocolError> {
        let rounded = value.round_ties_even();
        if !(f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&rounded) {
            return Err(ProtocolError::OutOfRange);
        }
        Ok(self.i16(rounded as i16))
    }

    /// `struct.pack('<hh', *(round(x) for x in position))`.
    pub fn position(&mut self, position: (f64, f64)) -> Result<&mut Self, ProtocolError> {
        self.coordinate(position.0)?.coordinate(position.1)
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(bytes);
        self
    }

    /// `_pstr(text)`: the UTF-8 length as `u16`, then the text.
    pub fn pstr(&mut self, text: &str) -> Result<&mut Self, ProtocolError> {
        let length = u16::try_from(text.len()).map_err(|_| ProtocolError::OutOfRange)?;
        Ok(self.u16(length).bytes(text.as_bytes()))
    }

    /// A vector of the scene update: the item count as `u16`, then the items.
    pub fn vector<T: AsRef<[u8]>>(&mut self, items: &[T]) -> Result<&mut Self, ProtocolError> {
        self.u16(u16::try_from(items.len()).map_err(|_| ProtocolError::OutOfRange)?);
        for item in items {
            self.bytes(item.as_ref());
        }
        Ok(self)
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.bytes)
    }
}

/// Reads little endian fields, as `struct.unpack_from('<...', data, offset)`.
#[derive(Clone, Copy, Debug)]
pub struct Reader<'a> {
    bytes: &'a [u8],
}

macro_rules! read_fields {
    ($($name:ident: $type:ty),*) => {$(
        pub fn $name(&mut self) -> Result<$type, ProtocolError> {
            const SIZE: usize = std::mem::size_of::<$type>();
            let (field, rest) = self.bytes.split_first_chunk::<SIZE>().ok_or(ProtocolError::Truncated)?;
            self.bytes = rest;
            Ok(<$type>::from_le_bytes(*field))
        }
    )*};
}

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader { bytes }
    }

    /// A reader that starts at `offset`.
    pub fn at(bytes: &'a [u8], offset: usize) -> Result<Self, ProtocolError> {
        bytes.get(offset..).map(Reader::new).ok_or(ProtocolError::Truncated)
    }

    read_fields!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    pub fn take(&mut self, count: usize) -> Result<&'a [u8], ProtocolError> {
        let (taken, rest) = self.bytes.split_at_checked(count).ok_or(ProtocolError::Truncated)?;
        self.bytes = rest;
        Ok(taken)
    }

    pub fn remaining(&self) -> &'a [u8] {
        self.bytes
    }
}

/// `sixcube_server._frame(msg_id, payload)`: the length of the remainder as `u16`,
/// the message ID, four zero bytes, and the payload.
pub fn frame(msg_id: u16, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    let length = u16::try_from(payload.len() + 8).map_err(|_| ProtocolError::OutOfRange)?;
    let mut writer = Writer::new();
    writer.u16(length).u16(msg_id).u32(0).bytes(payload);
    Ok(writer.finish())
}

/// The frames of some packets, joined for one socket write.
pub fn frames(packets: &[Packet]) -> Result<Vec<u8>, ProtocolError> {
    let mut bytes = Vec::with_capacity(packets.iter().map(|packet| packet.body.len() + 10).sum());
    for packet in packets {
        bytes.extend_from_slice(&frame(packet.id, &packet.body)?);
    }
    Ok(bytes)
}

/// `props(skill, slot, count, end, next_charge)`: the cooldown of a skill slot. Python
/// has the defaults `count=-1`, `end=0` and `next_charge=0`.
pub fn props(skill: u32, slot: u8, count: i8, end: u64, next_charge: u64) -> Vec<u8> {
    let mut writer = Writer::new();
    writer.u32(skill).u8(slot).i8(count).u64(end).u64(next_charge);
    writer.finish()
}

/// The vectors of a scene update. Each item is an encoded record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scene {
    pub moves: Vec<Vec<u8>>,
    pub fires: Vec<Vec<u8>>,
    pub skills: Vec<Vec<u8>>,
    pub hp: Vec<Vec<u8>>,
    pub mp: Vec<Vec<u8>>,
    pub blown_bullets: Vec<Vec<u8>>,
    pub expired_bullets: Vec<Vec<u8>>,
    pub shields: Vec<Vec<u8>>,
    pub removed: Vec<Vec<u8>>,
}

/// `scene(moves=..., fires=..., ...)`.
pub fn scene(scene: &Scene) -> Result<Packet, ProtocolError> {
    let unused: Vec<Vec<u8>> = Vec::new();
    // The order of the vectors in the packet is not the order of the arguments.
    let vectors = [
        &scene.moves,
        &scene.fires,
        &scene.skills,
        &scene.hp,
        &unused,
        &scene.mp,
        &scene.blown_bullets,
        &scene.removed,
        &scene.expired_bullets,
        &scene.shields,
    ];
    let mut writer = Writer::new();
    for vector in vectors {
        writer.vector(vector)?;
    }
    Ok(Packet {
        id: SCENE,
        body: writer.finish(),
    })
}

/// `skill_event(skill, start, dest, target, owner=..., ready=...)`. Python has the
/// defaults `target=0`, `owner=1` and `ready=0`.
pub fn skill_event(
    skill: u32,
    start: (f64, f64),
    dest: (f64, f64),
    target: u32,
    owner: u32,
    ready: u8,
) -> Result<Vec<u8>, ProtocolError> {
    let mut writer = Writer::new();
    writer
        .u32(owner)
        .u32(target)
        .u32(skill)
        .position(start)?
        .position(dest)?
        .u8(ready)
        .u8(1);
    Ok(writer.finish())
}

/// `move_event(position, speed, kind, owner)`. Python has the default `owner=1`.
pub fn move_event(position: (f64, f64), speed: i16, kind: u8, owner: u32) -> Result<Vec<u8>, ProtocolError> {
    let mut writer = Writer::new();
    writer
        .u32(owner)
        .position(position)?
        .i16(speed)
        .u8(DIRECTION_NONE)
        .u8(kind);
    Ok(writer.finish())
}

/// `stop_move(scene_id, owner, position)`: stops the movement of a tank on the client
/// and sets its position.
pub fn stop_move(scene_id: u32, owner: u32, position: (f64, f64)) -> Result<Packet, ProtocolError> {
    let mut writer = Writer::new();
    writer.u32(scene_id).u32(owner).position(position)?;
    Ok(Packet {
        id: STOP_MOVE,
        body: writer.finish(),
    })
}

/// `portrait(body)` of `team_space_cooldowns`: the cooldown packet of a teammate, for
/// the portrait of that teammate. The portrait reads only the end time. With no
/// charges left, the end time is the later of the gap and the next recharge.
pub fn portrait(body: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    let mut reader = Reader::at(body, 5)?;
    let (count, end, charge) = (reader.i8()?, reader.u64()?, reader.u64()?);
    if count != 0 || charge <= end {
        return Ok(body.to_vec());
    }
    let mut writer = Writer::new();
    writer.bytes(&body[..6]).u64(charge).bytes(&body[14..]);
    Ok(writer.finish())
}

/// `immediate_positions(packets, scene_id)`: takes the teleports and stops out of the
/// scene updates and sends each as a `stop_move` packet, because the client puts the
/// moves of a scene update in the walk queue of the tank.
pub fn immediate_positions(packets: &[Packet], scene_id: u32) -> Result<Vec<Packet>, ProtocolError> {
    let mut result: Vec<Packet> = Vec::with_capacity(packets.len());
    for packet in packets {
        if packet.id != SCENE {
            result.push(packet.clone());
            continue;
        }
        let mut reader = Reader::new(&packet.body);
        let count = usize::from(reader.u16()?);
        if count == 0 {
            result.push(packet.clone());
            continue;
        }
        let mut moves: Vec<Vec<u8>> = Vec::new();
        for _ in 0..count {
            let record = reader.take(MOVE_SIZE)?;
            let mut fields = Reader::new(record);
            let (owner, x, y, speed) = (fields.u32()?, fields.i16()?, fields.i16()?, fields.i16()?);
            let (direction, kind) = (fields.u8()?, fields.u8()?);
            if kind == MOVE_SERVER && direction == DIRECTION_NONE && speed == 0 {
                // The moves before the stop go first, so that the order stays the same.
                if !moves.is_empty() {
                    result.push(scene(&Scene {
                        moves: std::mem::take(&mut moves),
                        ..Scene::default()
                    })?);
                }
                let stop = stop_move(scene_id, owner, (f64::from(x), f64::from(y)))?;
                if result.last() != Some(&stop) {
                    result.push(stop);
                }
            } else {
                moves.push(record.to_vec());
            }
        }
        let tail = reader.remaining();
        if !moves.is_empty() || tail.iter().any(|byte| *byte != 0) {
            let mut writer = Writer::new();
            writer.vector(&moves)?.bytes(tail);
            result.push(Packet {
                id: SCENE,
                body: writer.finish(),
            });
        }
    }
    Ok(result)
}

#[cfg(feature = "python")]
pub mod py {
    use super::{Packet, ProtocolError, Reader, Scene, Writer};
    use pyo3::exceptions::PyValueError;
    use pyo3::prelude::*;
    use pyo3::types::{PyBytes, PyList};

    type Point = (f64, f64);
    type PyPacket<'py> = (u16, Bound<'py, PyBytes>);

    pub fn error(error: ProtocolError) -> PyErr {
        PyValueError::new_err(match error {
            ProtocolError::OutOfRange => "a value does not fit in its packet field",
            ProtocolError::Truncated => "the packet is too short",
        })
    }

    /// A Python integer for a field with the given limits.
    fn field<T: TryFrom<i128>>(value: i128) -> PyResult<T> {
        T::try_from(value).map_err(|_| error(ProtocolError::OutOfRange))
    }

    fn packet<'py>(py: Python<'py>, packet: Packet) -> PyPacket<'py> {
        (packet.id, PyBytes::new(py, &packet.body))
    }

    #[pyfunction]
    #[pyo3(signature = (msg_id, payload=Vec::new()))]
    fn frame<'py>(py: Python<'py>, msg_id: i128, payload: Vec<u8>) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(
            py,
            &super::frame(field(msg_id)?, &payload).map_err(error)?,
        ))
    }

    #[pyfunction]
    #[pyo3(signature = (skill, slot, count=-1, end=0, next_charge=0))]
    fn props<'py>(
        py: Python<'py>,
        skill: i128,
        slot: i128,
        count: i128,
        end: i128,
        next_charge: i128,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let body = super::props(
            field(skill)?,
            field(slot)?,
            field(count)?,
            field(end)?,
            field(next_charge)?,
        );
        Ok(PyBytes::new(py, &body))
    }

    #[pyfunction]
    #[pyo3(signature = (*, moves=Vec::new(), fires=Vec::new(), skills=Vec::new(), hp=Vec::new(), mp=Vec::new(),
                        blown_bullets=Vec::new(), expired_bullets=Vec::new(), shields=Vec::new(), removed=Vec::new()))]
    #[allow(clippy::too_many_arguments)]
    fn scene<'py>(
        py: Python<'py>,
        moves: Vec<Vec<u8>>,
        fires: Vec<Vec<u8>>,
        skills: Vec<Vec<u8>>,
        hp: Vec<Vec<u8>>,
        mp: Vec<Vec<u8>>,
        blown_bullets: Vec<Vec<u8>>,
        expired_bullets: Vec<Vec<u8>>,
        shields: Vec<Vec<u8>>,
        removed: Vec<Vec<u8>>,
    ) -> PyResult<PyPacket<'py>> {
        let scene = Scene {
            moves,
            fires,
            skills,
            hp,
            mp,
            blown_bullets,
            expired_bullets,
            shields,
            removed,
        };
        Ok(packet(py, super::scene(&scene).map_err(error)?))
    }

    #[pyfunction]
    #[pyo3(signature = (skill, start, dest, target=0, *, owner=1, ready=0))]
    fn skill_event<'py>(
        py: Python<'py>,
        skill: i128,
        start: Point,
        dest: Point,
        target: i128,
        owner: i128,
        ready: i128,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let body = super::skill_event(field(skill)?, start, dest, field(target)?, field(owner)?, field(ready)?);
        Ok(PyBytes::new(py, &body.map_err(error)?))
    }

    #[pyfunction]
    #[pyo3(signature = (position, speed, kind, owner=1))]
    fn move_event<'py>(
        py: Python<'py>,
        position: Point,
        speed: i128,
        kind: i128,
        owner: i128,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let body = super::move_event(position, field(speed)?, field(kind)?, field(owner)?);
        Ok(PyBytes::new(py, &body.map_err(error)?))
    }

    #[pyfunction]
    fn stop_move<'py>(py: Python<'py>, scene_id: i128, owner: i128, position: Point) -> PyResult<PyPacket<'py>> {
        Ok(packet(
            py,
            super::stop_move(field(scene_id)?, field(owner)?, position).map_err(error)?,
        ))
    }

    #[pyfunction]
    fn portrait<'py>(py: Python<'py>, body: Vec<u8>) -> PyResult<Bound<'py, PyBytes>> {
        Ok(PyBytes::new(py, &super::portrait(&body).map_err(error)?))
    }

    #[pyfunction]
    fn immediate_positions<'py>(
        py: Python<'py>,
        packets: Vec<(u16, Vec<u8>)>,
        scene_id: i128,
    ) -> PyResult<Vec<PyPacket<'py>>> {
        let packets: Vec<Packet> = packets.into_iter().map(|(id, body)| Packet { id, body }).collect();
        let result = super::immediate_positions(&packets, field(scene_id)?).map_err(error)?;
        Ok(result.into_iter().map(|item| packet(py, item)).collect())
    }

    #[pyfunction]
    fn pstr<'py>(py: Python<'py>, text: &str) -> PyResult<Bound<'py, PyBytes>> {
        let mut writer = Writer::new();
        writer.pstr(text).map_err(error)?;
        Ok(PyBytes::new(py, &writer.finish()))
    }

    /// The field codes of a `struct` format with the `<` byte order, repeat counts
    /// expanded. Only the codes that the battle code uses.
    fn fields(format: &str) -> PyResult<Vec<char>> {
        let codes = format
            .strip_prefix('<')
            .ok_or_else(|| PyValueError::new_err("only < formats are supported"))?;
        let (mut result, mut repeat) = (Vec::new(), String::new());
        for code in codes.chars() {
            if code.is_ascii_digit() {
                repeat.push(code);
            } else if "BbHhIiQqfd".contains(code) {
                let count = if repeat.is_empty() {
                    1
                } else {
                    repeat.parse().map_err(|_| PyValueError::new_err("bad repeat count"))?
                };
                result.extend(std::iter::repeat_n(code, count));
                repeat.clear();
            } else {
                return Err(PyValueError::new_err("unsupported format code"));
            }
        }
        Ok(result)
    }

    /// `struct.pack(format, *values)` with the `Writer` of the engine.
    #[pyfunction]
    fn pack<'py>(py: Python<'py>, format: &str, values: Vec<Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyBytes>> {
        let fields = fields(format)?;
        if fields.len() != values.len() {
            return Err(PyValueError::new_err("the number of values does not match the format"));
        }
        let mut writer = Writer::new();
        for (code, value) in fields.into_iter().zip(values) {
            match code {
                'B' => writer.u8(field(value.extract()?)?),
                'b' => writer.i8(field(value.extract()?)?),
                'H' => writer.u16(field(value.extract()?)?),
                'h' => writer.i16(field(value.extract()?)?),
                'I' => writer.u32(field(value.extract()?)?),
                'i' => writer.i32(field(value.extract()?)?),
                'Q' => writer.u64(field(value.extract()?)?),
                'q' => writer.i64(field(value.extract()?)?),
                'f' => writer.f32(value.extract()?).map_err(error)?,
                _ => writer.f64(value.extract()?),
            };
        }
        Ok(PyBytes::new(py, &writer.finish()))
    }

    /// `list(struct.unpack_from(format, data, offset))` with the `Reader` of the engine.
    #[pyfunction]
    #[pyo3(signature = (format, data, offset=0))]
    fn unpack_from<'py>(py: Python<'py>, format: &str, data: Vec<u8>, offset: usize) -> PyResult<Bound<'py, PyList>> {
        let mut reader = Reader::at(&data, offset).map_err(error)?;
        let result = PyList::empty(py);
        for code in fields(format)? {
            match code {
                'B' => result.append(reader.u8().map_err(error)?)?,
                'b' => result.append(reader.i8().map_err(error)?)?,
                'H' => result.append(reader.u16().map_err(error)?)?,
                'h' => result.append(reader.i16().map_err(error)?)?,
                'I' => result.append(reader.u32().map_err(error)?)?,
                'i' => result.append(reader.i32().map_err(error)?)?,
                'Q' => result.append(reader.u64().map_err(error)?)?,
                'q' => result.append(reader.i64().map_err(error)?)?,
                'f' => result.append(reader.f32().map_err(error)?)?,
                _ => result.append(reader.f64().map_err(error)?)?,
            }
        }
        Ok(result)
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add("SCENE", super::SCENE)?;
        m.add("STOP_MOVE", super::STOP_MOVE)?;
        m.add_function(wrap_pyfunction!(frame, m)?)?;
        m.add_function(wrap_pyfunction!(props, m)?)?;
        m.add_function(wrap_pyfunction!(scene, m)?)?;
        m.add_function(wrap_pyfunction!(skill_event, m)?)?;
        m.add_function(wrap_pyfunction!(move_event, m)?)?;
        m.add_function(wrap_pyfunction!(stop_move, m)?)?;
        m.add_function(wrap_pyfunction!(portrait, m)?)?;
        m.add_function(wrap_pyfunction!(immediate_positions, m)?)?;
        m.add_function(wrap_pyfunction!(pstr, m)?)?;
        m.add_function(wrap_pyfunction!(pack, m)?)?;
        m.add_function(wrap_pyfunction!(unpack_from, m)?)?;
        Ok(())
    }
}
