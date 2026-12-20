# Lab 3 实验报告：进程与 stride 调度

- 姓名：韩晨远
- GitHub：FlowingFrost
- 分支：ch5
- 日期：2026-12-20

## 一、较上次实验新增的内容（5 行以内）

- 在新进程结构中迁移 `sys_get_time`、`mmap` 与 `munmap`：经当前进程页表安全写回时间，校验参数、权限和区间后完成匿名映射与解除映射。
- 实现 `sys_spawn`：按路径取得 ELF，为子进程建立独立的地址空间、内核栈和初始 TrapContext，登记父子关系并加入就绪队列，成功返回子进程 PID。
- 为每个进程增加优先级和 stride 字段，初始优先级为 16、初始 stride 为 0；实现 `sys_set_priority`，只接受不小于 2 的优先级。
- 将先进先出的就绪队列改为 stride 调度：选择 stride 最小者，选中后把 `BIG_STRIDE / priority` 累加到它的 stride，并采用可处理无符号回绕的比较方式。

## 二、实现与验证记录

- `sys_spawn` 不复制父进程地址空间，而是直接用 `TaskControlBlock::new(elf_data)` 创建目标程序的新进程，随后设置父指针、把子进程加入父进程的 `children`，并由 `add_task` 放入就绪队列；无效程序名返回 -1。
- `fork` 创建的子进程继承父进程的优先级与 stride；`exec` 只替换地址空间和 TrapContext，不改变进程的调度属性。
- 调度器 `BIG_STRIDE = 1 << 20`，当前实现以 `usize` 保存 stride。比较 `a` 与 `b` 时使用 `(a.wrapping_sub(b) as isize) < 0` 判断 `a` 是否更小，避免计数器回绕后被误判为大数。选中任务后计算 `BIG_STRIDE / priority`（至少为 1）并累加。
- `sys_get_time` 在写入前逐页检查用户页面的 W、U 权限，再把时间结构分成若干连续段复制；任一所涉页面不可写时返回 -1。`mmap` 把 `prot` 的低 0、1、2 位分别映射到页表权限 R、W、X 并加上 U 位，同时检查页对齐、溢出、权限位、用户地址范围及区间重叠；`munmap` 先验证整段已映射，再逐页解除并可拆分被部分覆盖的映射区域。
- 本地官方检查器运行 `make -C ci-user test CHAPTER=5` 得到 **Test passed: 15/15**，并确认 `lab1.md`、`lab2.md`、`lab3.md` 存在、命令成功退出。
- 同一次运行中六个 stride 子进程的归一化计数（计数/优先级）约为：优先级 5→5,144,720；6→5,056,000；7→5,145,942；8→5,137,150；9→5,171,466；10→5,227,520。最大值约为最小值的 1.034 倍，低于 1.5 的要求，说明分配的时间片与优先级近似成正比。

## 三、问答作业

### 1. 8 位 stride 的回绕示例

不会轮到 p1。p2 的时间片结束后，其 stride 应为 250 + 10 = 260；用 8 位无符号整数保存时截断为 260 mod 256 = 4。若按普通无符号大小比较，会认为 4 < 255，于是再次选择 p2；但在 stride 的偏序意义下，刚回绕的 4 实际上位于 255 之后，应选 p1。需要把差值看成模 256 的有符号距离，例如比较 255 与 4 时 `255.wrapping_sub(4) = 251`，按 8 位有符号数解释为 -5，故 255 更小。

### 2. 为什么优先级不小于 2 时有 STRIDE_MAX − STRIDE_MIN ≤ BigStride / 2

设 `p_i = BigStride / priority_i`。优先级 ≥ 2 意味着每个进程的步长都满足 `p_i ≤ BigStride / 2`。

初始所有 stride 都是 0，上界结论成立。假设某次调度前所有可运行进程的 stride 都在 `[m, m + BigStride/2]` 内，其中 m 是最小值。调度器只选择最小值 m 对应的进程并给它加上不超过 `BigStride/2` 的 pass，因此该进程的新 stride 不超过 `m + BigStride/2`；其余进程没有变化，本来就位于该区间内。于是调度后的最大值仍不超过原最小值加 `BigStride/2`，而新的最小值不小于原最小值，所以新的极差仍不超过 `BigStride/2`。由归纳法结论成立。这个上界保证最大值与最小值之差小于半个无符号计数空间，故模意义下的顺序判断不会产生真正的歧义。

### 3. 补全 Stride 的 `partial_cmp`

```rust
use core::cmp::Ordering;

struct Stride(u64);

impl PartialOrd for Stride {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        // 两个 stride 的差按 2^64 取模；最高位为 1 表示
        // 跨过了回绕边界，此时 self 在偏序上更小。
        let difference = self.0.wrapping_sub(other.0);
        if difference == 0 {
            // 题目假设两个 Stride 永远不会相等；仍需让接口完整。
            Some(Ordering::Equal)
        } else if difference < (1u64 << 63) {
            Some(Ordering::Greater)
        } else {
            Some(Ordering::Less)
        }
    }
}
```

也就是把 `self − other (mod 2^64)` 解释成 64 位有符号数：为负时返回 `Less`，为正时返回 `Greater`。以题目的 8 位例子类比：125 − 255 ≡ 126，最高位为 0，所以 125 大于 255，`125 < 255` 为 false；129 − 255 ≡ 130，按 8 位有符号数是 −126，所以 129 小于 255，`129 < 255` 为 true。实际使用这种比较器的前提是参与比较的 stride 的真实跨度小于半个计数空间；上面已说明，优先级至少为 2 并严格按算法推进时这一前提得到保证。

## 四、荣誉准则

完成过程中未与其他人交流；参考了课程 `rCore-Tutorial-Guide` 第五章、rCore-Tutorial-Test 测例源码、rCore-Tutorial-Checker 检查脚本及个人学习笔记，具体实现思路已记录在代码注释和本报告中。

我已知悉课程荣誉准则中关于交流、参考资料、独立完成、代码保管及不破坏评测系统的要求，并承诺遵守课程纪律。提交的实验代码仅用于完成本次课程实验。
