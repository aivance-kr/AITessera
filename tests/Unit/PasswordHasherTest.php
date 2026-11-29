<?php

declare(strict_types=1);

namespace Tests\Unit;

use App\Exception\ServerBusyException;
use App\Support\Password\InMemoryHashSemaphore;
use App\Support\Password\PasswordHasher;
use PHPUnit\Framework\TestCase;

final class PasswordHasherTest extends TestCase
{
    public function testHashUsesOwaspMinimumArgon2idParameters(): void
    {
        $hasher = new PasswordHasher(new InMemoryHashSemaphore(1));

        $hash = $hasher->hash('secret-pass-1234');

        self::assertStringStartsWith('$argon2id$v=19$m=19456,t=2,p=1$', $hash);
    }

    public function testVerifyAcceptsCorrectAndRejectsWrongPassword(): void
    {
        $hasher = new PasswordHasher(new InMemoryHashSemaphore(1));
        $hash = $hasher->hash('secret-pass-1234');

        self::assertTrue($hasher->verify('secret-pass-1234', $hash));
        self::assertFalse($hasher->verify('wrong-pass', $hash));
    }

    public function testVerifyAcceptsLegacyHashesWithOtherParameters(): void
    {
        $hasher = new PasswordHasher(new InMemoryHashSemaphore(1));

        // 해시 문자열에 파라미터가 들어 있으므로 예전 파라미터 해시도 그대로 검증돼야 한다.
        $legacy = password_hash('secret-pass-1234', PASSWORD_ARGON2ID, ['memory_cost' => 65536, 'time_cost' => 4, 'threads' => 1]);
        $bcrypt = password_hash('secret-pass-1234', PASSWORD_BCRYPT);

        self::assertTrue($hasher->verify('secret-pass-1234', $legacy));
        self::assertTrue($hasher->verify('secret-pass-1234', $bcrypt));
    }

    public function testNeedsRehashOnlyForHashesWithOtherParameters(): void
    {
        $hasher = new PasswordHasher(new InMemoryHashSemaphore(1));

        $legacy = password_hash('pw', PASSWORD_ARGON2ID, ['memory_cost' => 65536, 'time_cost' => 4, 'threads' => 1]);

        self::assertTrue($hasher->needsRehash($legacy));
        self::assertTrue($hasher->needsRehash(password_hash('pw', PASSWORD_BCRYPT)));
        self::assertFalse($hasher->needsRehash($hasher->hash('pw')));
    }

    public function testSemaphoreRejectsWorkBeyondMaxConcurrency(): void
    {
        $semaphore = new InMemoryHashSemaphore(1);

        $this->expectException(ServerBusyException::class);

        // 슬롯 1개를 점유한 상태에서 또 요청하면 즉시 거절돼야 한다.
        $semaphore->run(static fn (): mixed => $semaphore->run(static fn (): int => 1));
    }

    public function testSemaphoreReleasesSlotAfterWorkEvenOnException(): void
    {
        $semaphore = new InMemoryHashSemaphore(1);

        try {
            $semaphore->run(static function (): never {
                throw new \RuntimeException('boom');
            });
        } catch (\RuntimeException) {
            // 예외가 나도 슬롯은 반납돼야 한다.
        }

        self::assertSame(42, $semaphore->run(static fn (): int => 42));
    }
}
