//! IBus 的 GVariant 负载：把 IBus 1.5.34 `src/ibus*.c` 里的序列化布局照抄成 Rust 结构。
//!
//! IBus 对象在 D-Bus 上的形态是**无名字段元组**，第一项是 GType 名字（`IBusText` 等），
//! 第二项是 `a{sv}` attachments，之后是子类字段（`ibus_serializable_serialize_object`，
//! `src/ibusserializable.c`）。信号/方法参数则再包一层 `v`。
//!
//! 为什么不拿 `StructureBuilder` 拼：它按字段值的 `value_signature()` 推签名，而
//! `IBusText` 的 attrs 字段在签名里是 `v`（里面装 `IBusAttrList`）——用 `Value::Structure`
//! 拼出来会变成嵌套结构签名，用 `Value::Value` 拼出来会变成 variant-in-variant。
//! 所以字段用派生结构体声明（`Value` 字段的签名恒为 `v`），外层 `v` 由 [`Variant`]
//! 手写 serde 补上（zvariant 的 variant 线上格式 = 签名串 + 负载，见
//! `zvariant-5.9.2/src/dbus/ser.rs` 的 `StructSerializer::variant`）。
//!
//! 每个字段的顺序都以 1.5.34 的 `*_serialize` 源码为准，注释里点名出处；
//! 单测用 zvariant 自己反序列化一遍，签名或顺序错了会直接失败。

use std::collections::HashMap;

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};
use zvariant::{Signature, StructureBuilder, Type, Value};

/// attachments 字典：`a{sv}`。IBus 侧永远是空的，这里保留类型是为了签名正确。
pub type Attachments = HashMap<&'static str, Value<'static>>;

const KIND_TEXT: &str = "IBusText";
const KIND_ATTR_LIST: &str = "IBusAttrList";
const KIND_LOOKUP_TABLE: &str = "IBusLookupTable";
const KIND_ENGINE_DESC: &str = "IBusEngineDesc";
const KIND_COMPONENT: &str = "IBusComponent";

/// IBus 对象的 Rust 侧画像：D-Bus 签名 + 元组签名串（写 variant 头用）。
///
/// `SIGNATURE_STR` 与派生的 `Type::SIGNATURE` 必须一致，`variants::tests` 逐个核对。
pub trait IbusPayload: Type + Serialize {
    /// 该对象的元组签名（不含外层 `v`）。
    const SIGNATURE_STR: &'static str;
}

/// 一层 `v`：线上是「签名串 + 负载」，不是两层 variant。
///
/// 这是 zvariant 的 variant 编码协议本身：`Value` 的 `Serialize` 也是这么写的
/// （`value.rs` 里 `serialize_struct("Variant", 2)`）。手写一份的原因是
/// `Value` 的签名来自负载自身，而 `IBusText` 的外层签名由字段声明决定（attrs 是 `v`），
/// 两者对不上——见模块文档。
pub struct Variant<T> {
    value: T,
}

impl<T: IbusPayload> Variant<T> {
    /// 包一层 variant。
    pub fn new(value: T) -> Self {
        Self { value }
    }
}

impl<T> Type for Variant<T> {
    const SIGNATURE: &'static Signature = &Signature::Variant;
}

impl<T: IbusPayload> Serialize for Variant<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut structure = serializer.serialize_struct("Variant", 2)?;
        structure.serialize_field("signature", T::SIGNATURE_STR)?;
        structure.serialize_field("value", &self.value)?;
        structure.end()
    }
}

/// `IBusText`：`(s, a{sv}, s text, v attrs)`（`src/ibustext.c` 的 `ibus_text_serialize`）。
#[derive(Serialize, Type)]
pub struct IbusText {
    kind: &'static str,
    attachments: Attachments,
    /// 文本本身（上屏字符串 / preedit 串 / 候选词）。
    pub text: String,
    /// `IBusAttrList`；IBus 侧允许 NULL，序列化时会换成空表，这里直接给空表。
    pub attrs: Value<'static>,
}

impl IbusPayload for IbusText {
    const SIGNATURE_STR: &'static str = "(sa{sv}sv)";
}

/// `IBusAttrList`：`(s, a{sv}, av)`（`src/ibusattrlist.c`）。
#[derive(Serialize, Type)]
pub struct IbusAttrList {
    kind: &'static str,
    attachments: Attachments,
    attributes: Vec<Value<'static>>,
}

impl IbusPayload for IbusAttrList {
    const SIGNATURE_STR: &'static str = "(sa{sv}av)";
}

/// `IBusLookupTable`：`(s, a{sv}, u, u, b, b, i, av, av)`
/// （`src/ibuslookuptable.c` 的顺序：page_size, cursor_pos, cursor_visible, round,
/// orientation, candidates, labels）。
#[derive(Serialize, Type)]
pub struct IbusLookupTable {
    kind: &'static str,
    attachments: Attachments,
    /// 每页条数。
    pub page_size: u32,
    /// 高亮项在**本页**的下标。
    pub cursor_pos: u32,
    /// 是否显示高亮。
    pub cursor_visible: bool,
    /// 是否循环翻页；RustIme 不循环。
    pub round: bool,
    /// 0 = 横排（`IBUS_ORIENTATION_HORIZONTAL`）。
    pub orientation: i32,
    /// 候选词（`IBusText` 的 `av`）。
    pub candidates: Vec<Variant<IbusText>>,
    /// 候选序号标签（`IBusText` 的 `av`）。
    pub labels: Vec<Variant<IbusText>>,
}

impl IbusPayload for IbusLookupTable {
    const SIGNATURE_STR: &'static str = "(sa{sv}uubbiavav)";
}

/// `IBusEngineDesc`：`(s, a{sv}, …16 个字段)`（`src/ibusenginedesc.c`，
/// 注释明确说顺序不能动——ibus-qt 等也按这个顺序解析）。
#[derive(Serialize, Type)]
pub struct IbusEngineDesc {
    kind: &'static str,
    attachments: Attachments,
    /// 引擎名（`SetEngine` 用这个）。
    pub name: String,
    /// 显示名。
    pub longname: String,
    /// 说明。
    pub description: String,
    /// 语言代码。
    pub language: String,
    /// 许可证。
    pub license: String,
    /// 作者。
    pub author: String,
    /// 图标名（可空）。
    pub icon: String,
    /// 键盘布局（可空）。
    pub layout: String,
    /// 排序权重，越大越靠前。
    pub rank: u32,
    /// 切换热键（可空）。
    pub hotkeys: String,
    /// 面板图标上的字符。
    pub symbol: String,
    /// 设置程序命令行（可空）。
    pub setup: String,
    /// 布局变体。
    pub layout_variant: String,
    /// 布局选项。
    pub layout_option: String,
    /// 版本。
    pub version: String,
    /// 翻译域。
    pub textdomain: String,
    /// 从 properties 里取图标字符的键名。
    pub icon_prop_key: String,
}

impl IbusPayload for IbusEngineDesc {
    const SIGNATURE_STR: &'static str = "(sa{sv}ssssssssussssssss)";
}

/// `IBusComponent`：`(s, a{sv}, s×8, av, av)`（`src/ibuscomponent.c`）。
#[derive(Serialize, Type)]
pub struct IbusComponent {
    kind: &'static str,
    attachments: Attachments,
    /// 组件名，**必须等于**引擎进程 `RequestName` 的 well-known name，
    /// daemon 靠 `NameOwnerChanged` 按这个名字给组件挂 factory。
    pub name: String,
    /// 说明。
    pub description: String,
    /// 版本。
    pub version: String,
    /// 许可证。
    pub license: String,
    /// 作者。
    pub author: String,
    /// 主页。
    pub homepage: String,
    /// 启动命令行（`daemon` 在需要时会执行它再等 factory）。
    pub exec: String,
    /// 翻译域。
    pub textdomain: String,
    /// 观察路径；RustIme 不提供。
    pub observed_paths: Vec<Value<'static>>,
    /// 引擎列表。
    pub engines: Vec<Variant<IbusEngineDesc>>,
}

impl IbusPayload for IbusComponent {
    const SIGNATURE_STR: &'static str = "(sa{sv}ssssssssavav)";
}

/// 空 attachments（IBus 对象都带，但没人用）。
fn no_attachments() -> Attachments {
    Attachments::new()
}

/// 空 `IBusAttrList` 的 variant 形态；`IBusText.attrs` 用。
fn empty_attr_list() -> Value<'static> {
    let list = IbusAttrList {
        kind: KIND_ATTR_LIST,
        attachments: no_attachments(),
        attributes: Vec::new(),
    };
    Value::Structure(
        StructureBuilder::new()
            .add_field(list.kind)
            .add_field(list.attachments)
            .add_field(list.attributes)
            .build()
            .expect("三个字段的结构不可能为空"),
    )
}

impl IbusText {
    /// 造一条 `IBusText`。
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            kind: KIND_TEXT,
            attachments: no_attachments(),
            text: text.into(),
            attrs: empty_attr_list(),
        }
    }
}

impl IbusLookupTable {
    /// 造一张隐藏的空表（上屏后/失焦时发）。
    #[must_use]
    pub fn hidden() -> Self {
        Self {
            kind: KIND_LOOKUP_TABLE,
            attachments: no_attachments(),
            page_size: 0,
            cursor_pos: 0,
            cursor_visible: false,
            round: false,
            orientation: 0,
            candidates: Vec::new(),
            labels: Vec::new(),
        }
    }

    /// 按一页候选造表：标签为 `"1".."N"`，高亮跟随 `CandidatePage::selected`。
    #[must_use]
    pub fn page(page: &ime_core::CandidatePage) -> Self {
        let visible = page.visible();
        let candidates = visible
            .iter()
            .map(|c| Variant::new(IbusText::new(c.text.as_str())))
            .collect();
        let labels = (1..=visible.len())
            .map(|n| Variant::new(IbusText::new(n.to_string())))
            .collect();
        Self {
            kind: KIND_LOOKUP_TABLE,
            attachments: no_attachments(),
            page_size: u32::from(page.len),
            cursor_pos: page.selected,
            cursor_visible: !visible.is_empty(),
            round: false,
            orientation: 0,
            candidates,
            labels,
        }
    }
}

impl IbusEngineDesc {
    /// RustIME 的引擎描述。字段与 `crate::engines_xml()` 同源（`crate` 常量），
    /// 两条注册路径不会漂移。
    #[must_use]
    pub fn rustime(version: &str, setup: &str) -> Self {
        Self {
            kind: KIND_ENGINE_DESC,
            attachments: no_attachments(),
            name: super::ENGINE_NAME.to_string(),
            longname: super::LONGNAME.to_string(),
            description: super::DESCRIPTION.to_string(),
            language: super::LANGUAGE.to_string(),
            license: super::LICENSE.to_string(),
            author: super::AUTHOR.to_string(),
            icon: String::new(),
            layout: super::LAYOUT.to_string(),
            rank: super::RANK,
            hotkeys: String::new(),
            symbol: super::SYMBOL.to_string(),
            setup: setup.to_string(),
            layout_variant: String::new(),
            layout_option: String::new(),
            version: version.to_string(),
            textdomain: "rustime".to_string(),
            icon_prop_key: String::new(),
        }
    }
}

impl IbusComponent {
    /// 造组件。`exec` 是 daemon 在需要拉起进程时执行的命令行。
    #[must_use]
    pub fn rustime(version: &str, exec: &str, setup: &str) -> Self {
        Self {
            kind: KIND_COMPONENT,
            attachments: no_attachments(),
            name: super::COMPONENT_NAME.to_string(),
            description: super::DESCRIPTION.to_string(),
            version: version.to_string(),
            license: super::LICENSE.to_string(),
            author: super::AUTHOR.to_string(),
            homepage: String::new(),
            exec: exec.to_string(),
            textdomain: "rustime".to_string(),
            observed_paths: Vec::new(),
            engines: vec![Variant::new(IbusEngineDesc::rustime(version, setup))],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 派生的 `Type::SIGNATURE` 与手写的元组签名必须逐字一致：
    /// 前者决定 D-Bus 怎么装箱，后者决定 variant 头怎么写，错一个 daemon 就解析不了。
    #[test]
    fn signatures_match_ibus_layout() {
        assert_eq!(IbusAttrList::SIGNATURE.to_string(), "(sa{sv}av)");
        assert_eq!(IbusText::SIGNATURE.to_string(), "(sa{sv}sv)");
        assert_eq!(IbusLookupTable::SIGNATURE.to_string(), "(sa{sv}uubbiavav)");
        assert_eq!(
            IbusEngineDesc::SIGNATURE.to_string(),
            "(sa{sv}ssssssssussssssss)"
        );
        assert_eq!(IbusComponent::SIGNATURE.to_string(), "(sa{sv}ssssssssavav)");
        assert_eq!(IbusAttrList::SIGNATURE_STR, "(sa{sv}av)");
        assert_eq!(IbusText::SIGNATURE_STR, "(sa{sv}sv)");
        assert_eq!(IbusLookupTable::SIGNATURE_STR, "(sa{sv}uubbiavav)");
        assert_eq!(IbusEngineDesc::SIGNATURE_STR, "(sa{sv}ssssssssussssssss)");
        assert_eq!(IbusComponent::SIGNATURE_STR, "(sa{sv}ssssssssavav)");
    }

    /// 解码端在签名 `v` 的槽位会多包一层 `Value::Value`（zvariant 的值表示习惯，
    /// 线上仍是单层 variant）；断言前先剥掉。
    fn unwrap_variant<'v, 'de>(value: &'v Value<'de>) -> &'v Value<'de> {
        match value {
            Value::Value(inner) => inner,
            other => other,
        }
    }

    /// 序列化一层 `v`，用 zvariant 自己解回来再交给断言：
    /// 签名或字段顺序错了，这里就会失败（解出来的是借用 `data` 的值，所以用回调）。
    fn roundtrip<T: IbusPayload>(value: T, inspect: impl FnOnce(&Value<'_>)) {
        let ctxt = zvariant::serialized::Context::new_dbus(zvariant::LE, 0);
        let data = zvariant::to_bytes(ctxt, &Variant::new(value)).expect("序列化失败");
        let (decoded, consumed) = data.deserialize::<Value>().expect("反序列化失败");
        assert_eq!(consumed, data.bytes().len(), "尾随字节说明签名与内容不一致");
        inspect(&decoded);
    }

    #[test]
    fn text_encodes_as_single_variant_with_attr_list() {
        roundtrip(IbusText::new("你好"), |decoded| {
            let Value::Structure(structure) = decoded else {
                panic!("variant 里应该是元组，实际 {decoded:?}");
            };
            assert_eq!(structure.signature().to_string(), "(sa{sv}sv)");
            let fields = structure.fields();
            assert_eq!(fields[0], Value::Str(KIND_TEXT.into()));
            assert_eq!(fields[2], Value::Str("你好".into()));
            // attrs 是 `v`，里面必须是 `(sa{sv}av)` 的空属性表，而不是 variant-in-variant。
            let Value::Structure(attrs) = unwrap_variant(&fields[3]) else {
                panic!("attrs 应该是结构，实际 {:?}", fields[3]);
            };
            assert_eq!(attrs.signature().to_string(), "(sa{sv}av)");
            assert_eq!(attrs.fields()[0], Value::Str(KIND_ATTR_LIST.into()));
        });
    }

    #[test]
    fn lookup_table_orders_candidates_and_labels() {
        let mut page = ime_core::CandidatePage::EMPTY;
        page.push(ime_core::Candidate::new(
            "你好",
            "ni hao",
            ime_core::CandidateKind::Phrase,
        ));
        page.push(ime_core::Candidate::new(
            "你",
            "ni",
            ime_core::CandidateKind::SingleChar,
        ));
        page.set_paging(0, 2, false, false);
        page.selected = 1;

        roundtrip(IbusLookupTable::page(&page), |decoded| {
            let Value::Structure(table) = decoded else {
                panic!("应该是元组");
            };
            assert_eq!(table.signature().to_string(), "(sa{sv}uubbiavav)");
            let fields = table.fields();
            assert_eq!(fields[2], Value::U32(2), "page_size");
            assert_eq!(fields[3], Value::U32(1), "cursor_pos 跟选中项走");
            assert_eq!(fields[4], Value::Bool(true), "cursor_visible");
            let Value::Array(candidates) = &fields[7] else {
                panic!("候选应该是 av");
            };
            assert_eq!(candidates.len(), 2);
            let Value::Array(labels) = &fields[8] else {
                panic!("标签应该是 av");
            };
            assert_eq!(labels.len(), 2);
            let Value::Structure(label0) = unwrap_variant(&labels[0]) else {
                panic!("标签元素是 IBusText 元组");
            };
            assert_eq!(label0.fields()[2], Value::Str("1".into()));
        });
    }

    #[test]
    fn component_carries_engine_list_for_set_engine() {
        roundtrip(
            IbusComponent::rustime(
                "0.3.0",
                "/usr/libexec/ime-frontend-ibus --ibus",
                "ime-settings",
            ),
            |decoded| {
                let Value::Structure(component) = decoded else {
                    panic!("应该是元组");
                };
                assert_eq!(component.signature().to_string(), "(sa{sv}ssssssssavav)");
                let fields = component.fields();
                assert_eq!(fields[0], Value::Str(KIND_COMPONENT.into()));
                assert_eq!(
                    fields[2],
                    Value::Str(super::super::COMPONENT_NAME.into()),
                    "组件名必须能和 RequestName 对上"
                );
                // 字段 9 = textdomain，10 = observed_paths，11 = engines。
                let Value::Array(engines) = &fields[11] else {
                    panic!("engines 应该是 av");
                };
                assert_eq!(engines.len(), 1);
                let Value::Structure(desc) = unwrap_variant(&engines[0]) else {
                    panic!("引擎描述是 IBusEngineDesc 元组");
                };
                assert_eq!(desc.signature().to_string(), "(sa{sv}ssssssssussssssss)");
                assert_eq!(
                    desc.fields()[2],
                    Value::Str(super::super::ENGINE_NAME.into()),
                    "SetEngine 按这个找引擎"
                );
            },
        );
    }
}
