//! mmap 的唯一允许点 —— 全仓库只有本模块含 `unsafe`。
//!
//! 总 Spec 0.3 有两句话是互相冲突的：「`#![forbid(unsafe_code)]` 为默认」与
//! 「必须用 unsafe 的地方（mmap、FFI）集中在独立模块并写注释说明不变量」。
//! `forbid` 在语义上不可被局部 `allow` 覆盖，二者无法同时成立。本项目的取舍是：
//! **默认级别保持为 `deny`（等价地禁止），只有本模块被显式 `allow` 并逐条列出不变量**，
//! 这样既满足「集中 + 注释」的可审计要求，又保留了 Spec 想要的那道闸。
//! 决策与备选方案记录在 `docs/phase-2.md` §7.2，待人工确认。
//!
//! ## 不变量
//!
//! 1. **只读**：`File` 必须以只读方式打开，映射用默认的 `Prot::READ` + 私有页，
//!    本 crate 从不向映射区写入。
//! 2. **生命周期**：返回的 `Mmap` 只被 [`crate::dict::Dict`] 持有一份，`Dict` 不实现
//!    `Clone`/`Copy`，其暴露的 `&'a [u8]` 视图与映射同生共死，不存在「映射先于切片释放」
//!    的悬垂窗口。
//! 3. **边界**：调用方拿到映射后先跑 [`crate::dict::Header::parse`]，段越界会返回
//!    `DictError::SectionOutOfBounds`；后续所有读取都走 `slice::get(..)`，不会 panic 越界。
//! 4. **外部修改（残余风险，无法在本模块消除）**：映射存续期间词库文件若被截断或改写，
//!    访问被移出的页会触发 `SIGBUS`，这是进程级崩溃而非可捕获错误。因此词库文件放在
//!    用户私有数据目录、只由 `ime-dict-tool` 独占生成，`ime-dict-tool verify` 提供离线
//!    全量 CRC 校验。我们用的 memmap2 0.9.11 里 `Mmap::map` 本身就是 `unsafe fn`
//!    （`registry/src/.../memmap2-0.9.11/src/lib.rs:429`），
//!    我们不退回旧版本的「安全」API 来绕过这道检查。

use std::fs::File;
use std::io;

use memmap2::Mmap;

/// 只读映射整个文件。
///
/// 调用方必须保证上面「不变量」一节成立，尤其是第 1、3 条：`file` 以只读方式打开，
/// 且拿到的映射在使用前经过结构校验。
pub(crate) fn open_readonly(file: &File) -> Result<Mmap, io::Error> {
    // SAFETY: 见模块头的四条不变量。`file` 由借用检查器保证在本函数返回前有效；
    // 映射为只读私有页，本 crate 无写路径。残余的 SIGBUS 风险由「文件归我们独占」约束。
    #[allow(unsafe_code)]
    let mmap = unsafe { memmap2::Mmap::map(file) }?;
    Ok(mmap)
}
