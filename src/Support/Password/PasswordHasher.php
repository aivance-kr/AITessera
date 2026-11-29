<?php

declare(strict_types=1);

namespace App\Support\Password;

/**
 * 비밀번호 해시·검증의 단일 진입점 — Argon2id 파라미터를 한곳에서 관리한다.
 *
 * 파라미터는 OWASP 최소 권장치(m=19MiB, t=2, p=1)다. 해시 문자열
 * (`$argon2id$v=19$m=…,t=…,p=…`)에 파라미터가 들어 있으므로 예전 파라미터 해시도 그대로
 * 검증되고, needsRehash() 로 로그인 시 점진적으로 새 파라미터로 전환한다.
 * 해시 계산은 메모리를 많이 쓰므로 세마포어로 동시 실행 수를 제한한다.
 */
final readonly class PasswordHasher
{
    /** @var array{memory_cost: int, time_cost: int, threads: int} */
    public const array OPTIONS = [
        'memory_cost' => 19456, // KiB = 19MiB
        'time_cost' => 2,
        'threads' => 1,
    ];

    /**
     * 존재하지 않는 계정 검증용 더미 해시(현재 파라미터, 임의 평문) — 절대 일치하지 않는다.
     */
    private const string DUMMY_HASH = '$argon2id$v=19$m=19456,t=2,p=1$RUNQVzNYU0cyVk0xSDFnUA$cFlDWPMWUGaybBhxYsfMLucC2KlpQgOZnZ0e48KKqGU';

    public function __construct(private HashSemaphoreInterface $semaphore)
    {
    }

    public function hash(string $password): string
    {
        return $this->semaphore->run(
            static fn (): string => password_hash($password, PASSWORD_ARGON2ID, self::OPTIONS),
        );
    }

    public function verify(string $password, string $hash): bool
    {
        return $this->semaphore->run(static fn (): bool => password_verify($password, $hash));
    }

    /**
     * 계정이 없을 때도 실제 검증과 같은 비용(시간·세마포어 점유)을 치르게 한다.
     * 응답 시간이나 503 여부로 계정 존재를 추측하는 사용자 열거를 막기 위함이다.
     */
    public function verifyDummy(string $password): void
    {
        $this->verify($password, self::DUMMY_HASH);
    }

    /**
     * 해시가 현재 알고리즘·파라미터와 다르면 TRUE — 검증 성공 직후 재해시 여부 판단용.
     */
    public function needsRehash(string $hash): bool
    {
        return password_needs_rehash($hash, PASSWORD_ARGON2ID, self::OPTIONS);
    }
}
