// 仓库没装 @types/node，这里只给单元测试用到的几个 node:test / node:assert 函数补上类型。
// 以后装了 @types/node 就删掉这个文件。

declare module "node:test" {
  type TestFn = () => void | Promise<void>;
  export default function test(name: string, fn: TestFn): Promise<void>;
}

declare module "node:assert/strict" {
  interface Assert {
    (value: unknown, message?: string): asserts value;
    ok(value: unknown, message?: string): asserts value;
    equal<T>(actual: unknown, expected: T, message?: string): asserts actual is T;
    notEqual(actual: unknown, expected: unknown, message?: string): void;
    deepEqual<T>(actual: unknown, expected: T, message?: string): asserts actual is T;
    match(value: string, pattern: RegExp, message?: string): void;
    rejects(
      block: Promise<unknown> | (() => Promise<unknown>),
      expected?: ((err: unknown) => boolean) | RegExp | object,
      message?: string,
    ): Promise<void>;
  }
  const assert: Assert;
  export default assert;
}
